// SPDX-License-Identifier: GPL-2.0-or-later
//! Putting a backup back where its world is.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sunset_types::FORMAT;

use crate::backup::{Part, hold};
use crate::{Backup, Claim, Error, Instance, file};

/// What happens to the world that a backup replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Current {
    BackUp,
    /// The user chose to lose it.
    Discard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    pub folder: PathBuf,
    /// Of what was there before.
    pub backup: Option<Backup>,
}

/// Two worlds changing places, which no file system does in one step that works
/// everywhere. Paths are from `game/`, unless they aren't in it.
#[derive(Debug, Serialize, Deserialize)]
struct Swap {
    format: u32,
    world: String,
    /// Where the world is moved to.
    old: String,
    /// What takes its place.
    new: String,
}

impl Claim {
    /// Makes a world what it was when it was backed up. Until the backup has been
    /// unpacked, and what is there now backed up, nothing changes. Fails with
    /// [`Error::WorldOpen`] if a game has it open. Backups aren't pruned, so that
    /// this can be undone.
    pub fn restore(&self, backup: &Backup, current: Current) -> Result<Restored, Error> {
        self.finish_restore()?;
        let saves = self.worlds_folder()?;
        fs::create_dir_all(&saves).map_err(file::error(&saves))?;
        let world = saves.join(&backup.world);
        let exists = exists(&world)?;
        // A link stays one, and it's what it leads to that is replaced.
        let real = match exists {
            true => fs::canonicalize(&world).map_err(file::error(&world))?,
            false => {
                let saves = fs::canonicalize(&saves).map_err(file::error(&saves))?;
                saves.join(&backup.world)
            }
        };
        let hold = exists.then(|| hold(&backup.world, &real)).transpose()?;
        let folder = real.parent().unwrap_or(&saves);
        // Another instance could be busy in a folder that isn't in this one.
        let game = self.real_game()?;
        if folder.starts_with(&game) {
            file::clean(folder);
        }
        let new = New(file::part_path(folder));
        backup.unpack(&new.0)?;
        if !exists {
            file::rename(&new.0, &real)?;
            file::sync(folder)?;
            return Ok(Restored { folder: world, backup: None });
        }
        let part = match current {
            Current::BackUp => Some(Part::new(self, &backup.world, &real)?),
            Current::Discard => None,
        };
        let saved = part.map(Part::finish).transpose()?;
        let old = new.0.with_extension("old");
        let text = |path: &Path| {
            let path = path.strip_prefix(&game).unwrap_or(path);
            let invalid = || io::Error::new(ErrorKind::InvalidInput, "its path isn't Unicode");
            path.to_str().map(str::to_owned).ok_or_else(|| file::error(path)(invalid()))
        };
        let swap =
            Swap { format: FORMAT, world: text(&real)?, old: text(&old)?, new: text(&new.0)? };
        file::write(&self.restore_path(), &toml::to_string(&swap)?)?;
        // Windows doesn't rename a folder with an open file in it, so there it's
        // the game's that keeps this from happening.
        let hold = hold.filter(|_| !cfg!(windows));
        let moved = file::rename(&real, &old);
        if moved.is_ok() {
            // From here on it's finished even after a crash.
            std::mem::forget(new);
        }
        let finished = match file::stopped() {
            true => Ok(()),
            false => self.finish_restore(),
        };
        drop(hold);
        moved?;
        finished?;
        Ok(Restored { folder: world, backup: saved })
    }

    /// Finishes putting a world in another's place if that was interrupted, or
    /// takes it back if it had not begun.
    pub(crate) fn finish_restore(&self) -> Result<(), Error> {
        let path = self.restore_path();
        let Some(swap) = file::read_toml::<Swap>(&path)? else { return Ok(()) };
        let game = self.real_game()?;
        let (world, old, new) = (game.join(swap.world), game.join(swap.old), game.join(swap.new));
        let folder = world.parent().unwrap_or(&game);
        if !exists(&old)? {
            // It had not begun, or all that was left was removing this.
            file::remove_folder(&new)?;
            return file::remove(&path);
        }
        match (exists(&world)?, exists(&new)?) {
            (false, true) => file::rename(&new, &world)?,
            // Someone took it, so this is better than nothing.
            (false, false) => file::rename(&old, &world)?,
            // One with its name was made in the meantime.
            (true, true) => file::rename(&new, &free_name(&world)?)?,
            (true, false) => {}
        }
        // Before the old one goes away.
        file::sync(folder)?;
        if exists(&old)? {
            // What is called that is cleaned up if it can't be removed now.
            let part = file::part_path(folder);
            file::rename(&old, &part)?;
            file::remove(&path)?;
            let _ = file::remove_folder(&part);
            return Ok(());
        }
        file::remove(&path)
    }
}

impl Instance {
    fn real_game(&self) -> Result<PathBuf, Error> {
        let game = self.game();
        fs::canonicalize(&game).map_err(file::error(&game))
    }

    pub(crate) fn restore_path(&self) -> PathBuf {
        self.folder.join("instance.restore")
    }
}

/// An unpacked backup, which is removed if it isn't used.
struct New(PathBuf);

impl Drop for New {
    fn drop(&mut self) {
        if !file::stopped() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// Links count even if they lead nowhere.
fn exists(path: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(file::error(path)(e)),
    }
}

fn free_name(world: &Path) -> Result<PathBuf, Error> {
    let name = world.file_name().unwrap_or_default().to_string_lossy();
    for n in 1.. {
        let number = if n == 1 { String::new() } else { format!(" {n}") };
        let path = world.with_file_name(format!("{name} (restored{number})"));
        if !exists(&path)? {
            return Ok(path);
        }
    }
    unreachable!("the names don't end")
}

#[cfg(test)]
mod tests;
