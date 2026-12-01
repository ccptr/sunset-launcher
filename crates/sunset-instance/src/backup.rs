// SPDX-License-Identifier: GPL-2.0-or-later
//! Backups of worlds: `backups/<instance>/<world>/<timestamp>.tar.zst`.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use jiff::{SignedDuration, Timestamp};
use tar::{Archive, Builder, EntryType, Header};
use zstd::stream::read::Decoder;
use zstd::stream::write::Encoder;

use crate::worlds::{Hold, SESSION_LOCK};
use crate::{Claim, Error, Instance, World, file, nbt};

/// Region files are compressed already, so a higher level only takes longer.
const LEVEL: i32 = 1;
const EXTENSION: &str = ".tar.zst";
/// First in every backup, so that only its start has to be read for them.
const LEVEL_DATS: [&str; 2] = ["level.dat", "level.dat_old"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub path: PathBuf,
    /// The name of the world's folder.
    pub world: OsString,
    pub made: Timestamp,
    /// In bytes.
    pub size: u64,
}

/// A world that has to be backed up, but can't be.
#[derive(Debug, thiserror::Error)]
#[error("{}: {why}", world.display())]
pub struct NotBackedUp {
    pub world: OsString,
    pub why: Box<Error>,
}

impl Instance {
    /// A world's, latest first. It may have been deleted since.
    pub fn backups(&self, world: &OsStr) -> Result<Vec<Backup>, Error> {
        let folder = self.backups.join(world);
        let mut found = Vec::new();
        for entry in entries(&folder)? {
            let name = entry.file_name();
            let Some(made) = name.to_str().and_then(parse_name) else { continue };
            let meta = entry.metadata().map_err(file::error(&entry.path()))?;
            if meta.is_file() {
                let (path, world) = (entry.path(), world.to_owned());
                found.push(Backup { path, world, made, size: meta.len() });
            }
        }
        found.sort_by_key(|b| Reverse(b.made));
        Ok(found)
    }

    /// Every world's, deleted ones included, latest first.
    pub fn all_backups(&self) -> Result<Vec<Backup>, Error> {
        let mut found = Vec::new();
        for entry in entries(&self.backups)? {
            if entry.path().is_dir() {
                found.extend(self.backups(&entry.file_name())?);
            }
        }
        found.sort_by(|a, b| b.made.cmp(&a.made).then_with(|| a.world.cmp(&b.world)));
        Ok(found)
    }
}

impl Claim {
    /// Backs up all worlds but those the user chose to `skip`. To be done before
    /// committing another game version, and not while the game runs.
    ///
    /// Fails with [`Error::NotBackedUp`] if one can't be, and then there is no
    /// backup of any: it's likely to be tried again, and the same backups twice
    /// would leave less room for older ones.
    pub fn back_up(&self, skip: impl Fn(&World) -> bool) -> Result<Vec<Backup>, Error> {
        self.finish_restore()?;
        let mut worlds = self.worlds()?;
        worlds.retain(|w| !skip(w));
        // First, so that all that are open are known at once.
        let mut held = Vec::new();
        let mut not = Vec::new();
        for world in worlds {
            match hold(&world.name, &world.folder) {
                Ok(hold) => held.push((world, hold)),
                Err(why) => not.push(NotBackedUp { world: world.name, why: Box::new(why) }),
            }
        }
        let mut parts = Vec::new();
        if not.is_empty() {
            for (world, _hold) in &held {
                match Part::new(self, &world.name, &world.folder) {
                    Ok(part) => parts.push(part),
                    Err(why) => {
                        let (world, why) = (world.name.clone(), Box::new(why));
                        not.push(NotBackedUp { world, why });
                        break;
                    }
                }
            }
        }
        match not.is_empty() {
            true => parts.into_iter().map(Part::finish).collect(),
            false => Err(Error::NotBackedUp(not)),
        }
    }

    /// Deletes the oldest backups: of each world those that are more than
    /// `keep`, and then of all of them until they fit in `budget` bytes. A
    /// world's latest always stays. To be done after the commit they were made
    /// for, as until then a failure may lead to more being made.
    pub fn prune(&self, keep: u32, budget: Option<u64>) -> Result<Vec<Backup>, Error> {
        let mut seen = HashMap::<_, u32>::new();
        let (mut kept, mut deleted) = (Vec::new(), Vec::new());
        for backup in self.all_backups()? {
            let nth = seen.entry(backup.world.clone()).or_default();
            *nth += 1;
            match *nth <= keep.max(1) {
                true => kept.push((backup, *nth == 1)),
                false => deleted.push(backup),
            }
        }
        let mut size: u64 = kept.iter().map(|(b, _)| b.size).sum();
        for (backup, latest) in kept.into_iter().rev() {
            if budget.is_some_and(|budget| size > budget) && !latest {
                size -= backup.size;
                deleted.push(backup);
            }
        }
        for backup in &deleted {
            file::delete(&backup.path)?;
        }
        Ok(deleted)
    }
}

/// Keeps a world from being opened, if it isn't open.
pub fn hold(name: &OsStr, folder: &Path) -> Result<Hold, Error> {
    let hold = Hold::new(folder).map_err(file::error(&folder.join(SESSION_LOCK)))?;
    hold.ok_or_else(|| Error::WorldOpen(name.to_owned()))
}

/// A backup that doesn't have its name yet, and is deleted if it doesn't get it.
pub struct Part {
    path: PathBuf,
    folder: PathBuf,
    world: OsString,
    finished: bool,
}

impl Part {
    /// Of a world that is held.
    pub fn new(instance: &Instance, world: &OsStr, folder: &Path) -> Result<Self, Error> {
        let backups = instance.backups.join(world);
        fs::create_dir_all(&backups).map_err(file::error(&backups))?;
        file::clean(&backups);
        let path = file::part_path(&backups);
        let part = Self { path, folder: backups, world: world.to_owned(), finished: false };
        write(folder, world, &part.path)?;
        Ok(part)
    }

    pub fn finish(mut self) -> Result<Backup, Error> {
        let mut made = Timestamp::now();
        let mut path = self.folder.join(name(made));
        while path.exists() {
            made += SignedDuration::from_millis(1);
            path = self.folder.join(name(made));
        }
        // As its name has no more than milliseconds.
        made = name(made).strip_suffix(EXTENSION).and_then(parse_time).unwrap_or(made);
        file::rename(&self.path, &path)?;
        self.finished = true;
        // The folders may be new.
        for folder in self.folder.ancestors().take(4) {
            file::sync(folder)?;
        }
        let size = fs::metadata(&path).map_err(file::error(&path))?.len();
        Ok(Backup { path, world: std::mem::take(&mut self.world), made, size })
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.finished && !file::stopped() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Without colons, which Windows doesn't allow.
fn name(made: Timestamp) -> String {
    format!("{made:.3}{EXTENSION}").replace(':', "-")
}

fn parse_name(name: &str) -> Option<Timestamp> {
    parse_time(name.strip_suffix(EXTENSION)?)
}

fn parse_time(text: &str) -> Option<Timestamp> {
    let (date, time) = text.split_once('T')?;
    format!("{date}T{}", time.replace('-', ":")).parse().ok()
}

fn entries(folder: &Path) -> Result<Vec<fs::DirEntry>, Error> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound) => return Ok(Vec::new()),
        Err(e) => return Err(file::error(folder)(e)),
    };
    entries.map(|e| e.map_err(file::error(folder))).collect()
}

/// Something in a world.
struct Found {
    /// From the world's folder.
    path: PathBuf,
    is_dir: bool,
}

/// All there is in a world, in the order it's backed up. What a link leads to
/// is part of it, as the game changes that too.
fn find(world: &Path) -> Result<Vec<Found>, Error> {
    fn walk(
        world: &Path,
        folder: &Path,
        above: &mut Vec<PathBuf>,
        found: &mut Vec<Found>,
    ) -> Result<(), Error> {
        let full = world.join(folder);
        let error = || file::error(&full);
        let real = fs::canonicalize(&full).map_err(error())?;
        if above.contains(&real) {
            return Err(error()(io::Error::other("a link to a folder that it's in")));
        }
        above.push(real);
        for entry in fs::read_dir(&full).map_err(error())? {
            let name = entry.map_err(error())?.file_name();
            // Reading it would let go of the lock, or fail on Windows.
            if folder.as_os_str().is_empty() && name == SESSION_LOCK {
                continue;
            }
            let path = folder.join(name);
            let full = world.join(&path);
            let meta = fs::metadata(&full).map_err(file::error(&full))?;
            let is_dir = meta.is_dir();
            if !is_dir && !meta.is_file() {
                return Err(file::error(&full)(io::Error::other("neither a file nor a folder")));
            }
            found.push(Found { path: path.clone(), is_dir });
            if is_dir {
                walk(world, &path, above, found)?;
            }
        }
        above.pop();
        Ok(())
    }
    let mut found = Vec::new();
    walk(world, Path::new(""), &mut Vec::new(), &mut found)?;
    let first = |f: &Found| {
        let is = |name: &&str| f.path.as_os_str() == *name;
        LEVEL_DATS.iter().position(is).unwrap_or(LEVEL_DATS.len())
    };
    found.sort_by(|a, b| first(a).cmp(&first(b)).then_with(|| a.path.cmp(&b.path)));
    Ok(found)
}

/// On disk once this returns.
fn write(world: &Path, name: &OsStr, to: &Path) -> Result<(), Error> {
    let found = find(world)?;
    let error = || file::error(to);
    file::step().map_err(error())?;
    let out = File::create_new(to).map_err(error())?;
    let mut encoder = Encoder::new(out, LEVEL).map_err(error())?;
    encoder.include_checksum(true).map_err(error())?;
    let mut tar = Builder::new(BufWriter::with_capacity(1 << 17, encoder));
    for Found { path, is_dir } in found {
        let full = world.join(&path);
        file::step().map_err(file::error(&full))?;
        let appended = append(&mut tar, &full, &Path::new(name).join(path), is_dir);
        appended.map_err(file::error(&full))?;
    }
    let finish = || {
        let encoder = tar.into_inner()?.into_inner().map_err(io::IntoInnerError::into_error)?;
        file::step()?;
        encoder.finish()?.sync_all()
    };
    finish().map_err(error())
}

fn append(tar: &mut Builder<impl Write>, from: &Path, to: &Path, is_dir: bool) -> io::Result<()> {
    let mut header = Header::new_gnu();
    if is_dir {
        header.set_entry_type(EntryType::Directory);
        header.set_mode(0o755);
        header.set_size(0);
        return tar.append_data(&mut header, to, io::empty());
    }
    let file = File::open(from)?;
    let meta = file.metadata()?;
    let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    header.set_mtime(modified.unwrap_or_default().as_secs());
    header.set_entry_type(EntryType::Regular);
    header.set_mode(0o644);
    header.set_size(meta.len());
    append_data(tar, header, to, file)
}

fn append_data(
    tar: &mut Builder<impl Write>,
    mut header: Header,
    to: &Path,
    from: impl Read,
) -> io::Result<()> {
    // It may have got larger since.
    let mut data = from.take(header.size()?);
    tar.append_data(&mut header, to, &mut data)?;
    // What comes next would be taken for the rest of it.
    match data.limit() {
        0 => Ok(()),
        _ => Err(io::Error::other("it got smaller while it was backed up")),
    }
}

impl Backup {
    /// Of the world when it was backed up. `None` if it can't be read.
    pub fn data_version(&self) -> Option<i32> {
        let mut archive = self.open().ok()?;
        for entry in archive.entries().ok()?.take(LEVEL_DATS.len()) {
            let entry = entry.ok()?;
            let path = inside(&entry.path().ok()?)?;
            if !LEVEL_DATS.iter().any(|name| path.as_os_str() == *name) {
                break;
            }
            if let Some(version) = nbt::data_version(entry) {
                return Some(version);
            }
        }
        None
    }

    /// Unpacks it into a new folder, on disk once this returns.
    pub(crate) fn unpack(&self, to: &Path) -> Result<(), Error> {
        let bad = |why| Error::BadBackup { path: self.path.clone(), why };
        let mut archive = self.open().map_err(bad)?;
        let mut folders = vec![to.to_owned()];
        file::step().map_err(file::error(to))?;
        fs::create_dir(to).map_err(file::error(to))?;
        for entry in archive.entries().map_err(bad)? {
            let mut entry = entry.map_err(bad)?;
            let odd = || bad(io::Error::other("there is something in it that backups don't have"));
            let path = entry.path().map_err(bad)?;
            let full = to.join(inside(&path).ok_or_else(odd)?);
            drop(path);
            file::step().map_err(file::error(&full))?;
            match entry.header().entry_type() {
                EntryType::Directory => {
                    fs::create_dir(&full).map_err(file::error(&full))?;
                    folders.push(full);
                }
                EntryType::Regular => {
                    let mut file = File::create_new(&full).map_err(file::error(&full))?;
                    copy(&mut entry, &mut file, &full, bad)?;
                    let modified = entry.header().mtime().map_err(bad)?;
                    let modified = UNIX_EPOCH.checked_add(Duration::from_secs(modified));
                    // Nothing needs it, and not every file system has it.
                    let _ = modified.map(|time| file.set_modified(time));
                    file.sync_all().map_err(file::error(&full))?;
                }
                _ => return Err(odd()),
            }
        }
        // The checksum is at the end.
        io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(bad)?;
        for folder in &folders {
            file::sync(folder)?;
        }
        Ok(())
    }

    fn open(&self) -> io::Result<Archive<Decoder<'static, BufReader<File>>>> {
        Ok(Archive::new(Decoder::new(File::open(&self.path)?)?))
    }
}

/// Like [`io::copy`], telling apart which of the two failed.
fn copy(
    from: &mut impl Read,
    to: &mut File,
    path: &Path,
    bad: impl Fn(io::Error) -> Error,
) -> Result<(), Error> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => to.write_all(&buffer[..n]).map_err(file::error(path))?,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(bad(e)),
        }
    }
}

/// The path of something in a backup from the world's folder. `None` if it's
/// not in there.
fn inside(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let in_world = matches!(parts.next(), Some(Component::Normal(_)));
    let rest = parts.as_path();
    let stays = parts.all(|part| matches!(part, Component::Normal(_)));
    (in_world && stays && !rest.as_os_str().is_empty()).then(|| rest.to_owned())
}

#[cfg(test)]
mod tests;
