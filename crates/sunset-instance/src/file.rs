// SPDX-License-Identifier: GPL-2.0-or-later
//! Everything that changes a file of an instance goes through here, so that
//! tests can stop it anywhere.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use sunset_store::Store;
use sunset_types::{FORMAT, FileHash};

use crate::Error;

pub fn error(path: &Path) -> impl FnOnce(io::Error) -> Error {
    move |source| Error::File { path: path.to_owned(), source }
}

/// A path nothing else has, for something that isn't finished.
pub fn part_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    folder.join(format!(".sunset-{}-{now:x}-{count}.part", std::process::id()))
}

/// Removes what a crash left unfinished. It does no harm if that fails.
pub fn clean(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".sunset-") && name.ends_with(".part") {
            let path = entry.path();
            // Neither follows a link.
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir_all(&path));
        }
    }
}

/// `None` if there is no such file.
pub fn read(path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(error(path)(e)),
    }
}

/// `None` if there is no such file.
pub fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Error> {
    read(path)?.map(|text| parse(path, &text)).transpose()
}

pub fn parse<T: DeserializeOwned>(path: &Path, text: &str) -> Result<T, Error> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    // First, since nothing is known about what else a newer one has in it.
    if let Ok(Format { format }) = toml::from_str(text)
        && format > FORMAT
    {
        return Err(Error::Newer { path: path.to_owned(), format });
    }
    let error = |e| Error::Toml { path: path.to_owned(), source: Box::new(e) };
    toml::from_str(text).map_err(error)
}

/// Writes a file whole: whatever happens, it has its old contents or these.
pub fn write(path: &Path, text: &str) -> Result<(), Error> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let part = part_path(folder);
    let written = try_write(&part, path, text);
    if written.is_err() && !stopped() {
        let _ = fs::remove_file(&part);
    }
    written.map_err(error(path))?;
    sync(folder)
}

fn try_write(part: &Path, path: &Path, text: &str) -> io::Result<()> {
    step()?;
    let mut file = File::create_new(part)?;
    step()?;
    file.write_all(text.as_bytes())?;
    // On disk before it gets its name, so a name never stands for half a file.
    file.sync_all()?;
    drop(file);
    step()?;
    fs::rename(part, path)
}

/// Does nothing if there is no such file.
pub fn remove(path: &Path) -> Result<(), Error> {
    match delete(path)? {
        true => sync(path.parent().unwrap_or(Path::new("."))),
        false => Ok(()),
    }
}

/// Like [`remove`], without making it last. Whether there was such a file.
pub fn delete(path: &Path) -> Result<bool, Error> {
    step().map_err(error(path))?;
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(error(path)(e)),
    }
}

pub fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    step().map_err(error(from))?;
    fs::rename(from, to).map_err(error(from))
}

/// Puts a file of the store somewhere.
pub fn place(store: &Store, hash: &FileHash, to: &Path) -> Result<(), Error> {
    step().map_err(error(to))?;
    store.place(hash, to)?;
    Ok(())
}

/// Like [`place`], but the file is on disk before it gets its name, so that a
/// power cut can't leave half of it. The name isn't until its folder is synced.
pub fn install(store: &Store, hash: &FileHash, to: &Path) -> Result<(), Error> {
    let part = part_path(to.parent().unwrap_or(Path::new(".")));
    let installed = try_install(store, hash, &part, to);
    if installed.is_err() && !stopped() {
        let _ = fs::remove_file(&part);
    }
    installed
}

fn try_install(store: &Store, hash: &FileHash, part: &Path, to: &Path) -> Result<(), Error> {
    place(store, hash, part)?;
    step().map_err(error(to))?;
    // Windows only syncs what is open for writing.
    let opened = File::options().write(true).open(part);
    opened.and_then(|f| f.sync_all()).map_err(error(to))?;
    rename(part, to)
}

/// Removes a folder with all that is in it. Does nothing if there is none.
pub fn remove_folder(folder: &Path) -> Result<(), Error> {
    step().map_err(error(folder))?;
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(error(folder)(e)),
        _ => Ok(()),
    }
}

/// Removes a folder if there is nothing in it. Whether it was removed.
pub fn remove_empty(folder: &Path) -> Result<bool, Error> {
    step().map_err(error(folder))?;
    Ok(fs::remove_dir(folder).is_ok())
}

/// Makes what was renamed or removed in a folder last. Windows can't, and
/// doesn't need to.
pub fn sync(folder: &Path) -> Result<(), Error> {
    step().map_err(error(folder))?;
    match cfg!(unix) {
        true => File::open(folder).and_then(|f| f.sync_all()).map_err(error(folder)),
        false => Ok(()),
    }
}

#[cfg(not(test))]
pub fn step() -> io::Result<()> {
    Ok(())
}

#[cfg(not(test))]
pub fn stopped() -> bool {
    false
}

#[cfg(test)]
pub use testing::{after, step, stopped};

#[cfg(test)]
mod testing {
    use std::cell::Cell;
    use std::io;

    thread_local!(static LEFT: Cell<Option<usize>> = const { Cell::new(None) });

    /// Runs something as if the launcher died after this many steps. The
    /// second result is whether it got to the end.
    pub fn after<T>(steps: usize, f: impl FnOnce() -> T) -> (T, bool) {
        LEFT.set(Some(steps));
        let result = f();
        let finished = !stopped();
        LEFT.set(None);
        (result, finished)
    }

    /// Dead, so not even cleaning up happens.
    pub fn stopped() -> bool {
        LEFT.get() == Some(0)
    }

    pub fn step() -> io::Result<()> {
        match LEFT.get() {
            None => return Ok(()),
            Some(0 | 1) => LEFT.set(Some(0)),
            Some(n) => {
                LEFT.set(Some(n - 1));
                return Ok(());
            }
        }
        Err(io::Error::other("stopped by the test"))
    }
}
