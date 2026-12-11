// SPDX-License-Identifier: GPL-2.0-or-later
//! The worlds: a client's in `saves/`, a server's where `server.properties`
//! says. And the downgrade guard.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use sunset_types::{FileName, Side};

use crate::{Backup, Error, Instance, OURS, file, nbt, properties};

/// A server's settings, which are the user's: only `level-name` is read.
pub(crate) const SERVER_PROPERTIES: &str = "server.properties";
/// What a server calls its world if `server.properties` doesn't say.
const DEFAULT_LEVEL: &str = "world";

/// A folder in `saves/`, or a server's world.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct World {
    /// The folder's, which isn't always what the game calls it.
    pub name: OsString,
    pub folder: PathBuf,
    /// What it was last saved with. `None` if neither its `level.dat` nor the
    /// `level.dat_old` can be read.
    pub data_version: Option<i32>,
}

/// A world that the game may damage by opening it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsafeWorld {
    /// It's newer than the game, or there is no telling.
    pub world: World,
    /// The latest one that the game can open.
    pub backup: Option<Backup>,
}

impl Instance {
    /// By name. A server has one at most: the one it opens.
    pub fn worlds(&self) -> Result<Vec<World>, Error> {
        if self.spec()?.game.side == Side::Server {
            let name = self.level_name()?;
            let folder = self.game().join(&name);
            if !folder.is_dir() {
                return Ok(Vec::new());
            }
            let data_version = data_version(&folder);
            return Ok(vec![World { name: name.into(), folder, data_version }]);
        }
        let saves = self.saves();
        let entries = match fs::read_dir(&saves) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(file::error(&saves)(e)),
        };
        let mut worlds = Vec::new();
        for entry in entries {
            let entry = entry.map_err(file::error(&saves))?;
            let (name, folder) = (entry.file_name(), entry.path());
            // Ours are ones that aren't finished, or that are being replaced.
            if name.as_encoded_bytes().starts_with(b".sunset-") || !folder.is_dir() {
                continue;
            }
            let data_version = data_version(&folder);
            worlds.push(World { name, folder, data_version });
        }
        worlds.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(worlds)
    }

    /// The downgrade guard: the worlds that a game with this data version isn't
    /// safe for.
    pub fn unsafe_worlds(&self, game: i32) -> Result<Vec<UnsafeWorld>, Error> {
        let mut worlds = self.worlds()?;
        worlds.retain(|w| w.data_version.is_none_or(|v| v > game));
        let with_backup = |world: World| {
            let backups = self.backups(&world.name)?;
            let opens = |b: &Backup| b.data_version().is_some_and(|v| v <= game);
            Ok(UnsafeWorld { world, backup: backups.into_iter().find(opens) })
        };
        worlds.into_iter().map(with_backup).collect()
    }

    /// Where worlds are: in `saves/`, or for a server in `game/` itself.
    pub(crate) fn worlds_folder(&self) -> Result<PathBuf, Error> {
        Ok(match self.spec()?.game.side {
            Side::Client => self.saves(),
            Side::Server => self.game(),
        })
    }

    fn saves(&self) -> PathBuf {
        self.game().join("saves")
    }

    /// The folder in `game/` that a server opens as its world, from
    /// `level-name`. Fails if it isn't the name of one there, as the server
    /// would open one elsewhere, which can't be backed up.
    fn level_name(&self) -> Result<String, Error> {
        let path = self.game().join(SERVER_PROPERTIES);
        let name = match fs::read(&path) {
            Ok(bytes) => properties::get(&properties::decode(&bytes), "level-name"),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(file::error(&path)(e)),
        };
        let name = name.unwrap_or_else(|| DEFAULT_LEVEL.to_owned());
        match name.parse::<FileName>() {
            // Any server may be portable, or exported into a folder that is.
            Ok(_) if name.eq_ignore_ascii_case(OURS) => Err(Error::LevelNameOurs(name)),
            Ok(_) => Ok(name),
            Err(_) => Err(Error::LevelName(name)),
        }
    }
}

fn data_version(world: &Path) -> Option<i32> {
    // Opening something that isn't a file could wait forever.
    let read = |name| {
        let path = world.join(name);
        path.is_file().then(|| nbt::data_version(File::open(path).ok()?)).flatten()
    };
    read("level.dat").or_else(|| read("level.dat_old"))
}

pub const SESSION_LOCK: &str = "session.lock";

/// Keeps a world from being opened by a game until it's dropped. On Unix it also
/// stops once anything in this process closes another handle of `session.lock`.
#[derive(Debug)]
pub struct Hold {
    _file: Option<File>,
}

impl Hold {
    /// `None` if a game has the world open. Those before 1.16 don't lock it, so
    /// there is no way to tell with them.
    pub fn new(world: &Path) -> io::Result<Option<Self>> {
        let path = world.join(SESSION_LOCK);
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            // No game has opened it yet.
            _ => return Ok(Some(Self { _file: None })),
        }
        let file = File::options().read(true).write(true).open(path)?;
        Ok(try_lock(&file)?.then_some(Self { _file: Some(file) }))
    }
}

/// What Java locks with is something else than what std does.
#[cfg(unix)]
fn try_lock(file: &File) -> io::Result<bool> {
    use rustix::fs::{FlockOperation, fcntl_lock};
    use rustix::io::Errno;
    match fcntl_lock(file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        // Which one it is depends on the system.
        Err(Errno::AGAIN | Errno::ACCESS) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(unix))]
fn try_lock(file: &File) -> io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(fs::TryLockError::WouldBlock) => Ok(false),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
pub mod tests;
