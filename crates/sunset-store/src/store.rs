// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use sunset_types::{FileHash, Jar, JarMeta};

use crate::{Error, read_jar};

/// Raised when jars are read differently, so that they are read again.
const JAR_FORMAT: u32 = 1;

/// What [`Store::check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Good,
    Missing,
    /// Its contents aren't what its name says: something wrote to it, perhaps
    /// through a hard link in an instance.
    Damaged,
}

/// How a file got where it was placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    Linked,
    /// Hard links don't work there, so it was reflinked, or copied.
    Copied,
}

/// `<data>/store` and the metadata kept about what is in it.
#[derive(Debug, Clone)]
pub struct Store {
    files: PathBuf,
    incoming: PathBuf,
    checked: PathBuf,
    jars: PathBuf,
}

impl Store {
    pub fn open(data: &Path) -> Result<Self, Error> {
        let store = data.join("store");
        let store = Self {
            files: store.join("sha512"),
            incoming: store.join("incoming"),
            checked: store.join("checked"),
            jars: data.join("meta").join("jars"),
        };
        for folder in [&store.files, &store.incoming, &store.checked, &store.jars] {
            fs::create_dir_all(folder).map_err(|e| file_error(folder, e))?;
        }
        Ok(store)
    }

    /// Where the file with this hash is, or would be. A download can go straight
    /// here.
    pub fn path(&self, hash: &FileHash) -> PathBuf {
        sharded(&self.files, hash)
    }

    pub fn contains(&self, hash: &FileHash) -> bool {
        self.path(hash).is_file()
    }

    /// A new path to download to when the hash isn't known yet. See
    /// [`adopt`](Self::adopt).
    pub fn incoming(&self) -> PathBuf {
        unique(&self.incoming)
    }

    /// Moves a file from [`incoming`](Self::incoming) into place. `hash` has to
    /// be its hash, from downloading it.
    pub fn adopt(&self, file: &Path, hash: &FileHash) -> Result<(), Error> {
        // A good one stays, since instances are linked to it.
        if self.check(hash)? == Health::Good {
            return fs::remove_file(file).map_err(|e| file_error(file, e));
        }
        let to = self.path(hash);
        create_parent(&to)?;
        fs::rename(file, &to).map_err(|e| file_error(&to, e))?;
        self.record(hash);
        Ok(())
    }

    /// Copies a file into the store.
    pub fn import(&self, file: &Path) -> Result<FileHash, Error> {
        let mut from = File::open(file).map_err(|e| file_error(file, e))?;
        let part = Temp(self.incoming());
        let error = |e| file_error(&part.0, e);
        let mut to = File::create_new(&part.0).map_err(error)?;
        let hash = hash_into(&mut from, &mut to).map_err(|e| file_error(file, e))?;
        // On disk before it gets its name, so a name never stands for half a file.
        to.sync_all().map_err(error)?;
        drop(to);
        self.adopt(&part.0, &hash)?;
        Ok(hash)
    }

    /// Remembers a file's size and modification time, once its contents are
    /// known to be right. [`check`](Self::check) then needn't read it.
    pub fn record(&self, hash: &FileHash) {
        if let Some(stamp) = stamp(&self.path(hash)) {
            self.write_cache(&sharded(&self.checked, hash), stamp.as_bytes());
        }
    }

    /// Whether a file is still what it was. It is only read if its size or
    /// modification time changed. A damaged one is left where it is, as it may
    /// be the only copy; downloading it again replaces it.
    pub fn check(&self, hash: &FileHash) -> Result<Health, Error> {
        let path = self.path(hash);
        let before = match fs::metadata(&path) {
            Ok(_) => stamp(&path),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Health::Missing),
            Err(e) => return Err(file_error(&path, e)),
        };
        let recorded = fs::read_to_string(sharded(&self.checked, hash)).ok();
        if before.is_some() && before == recorded {
            return Ok(Health::Good);
        }
        if hash_file(&path)? != *hash {
            return Ok(Health::Damaged);
        }
        // Not if it was written to meanwhile.
        if before == stamp(&path) {
            self.record(hash);
        }
        Ok(Health::Good)
    }

    /// Whether the file at `path` is the one with this hash. It isn't read if it
    /// is a link to the store's. Having the same size and modification time isn't
    /// enough: several files can get them at once.
    pub fn is(&self, hash: &FileHash, path: &Path) -> Result<bool, Error> {
        // Something written through a link changed the store's as well.
        if same_file::is_same_file(path, self.path(hash)).unwrap_or(false)
            && self.check(hash)? == Health::Good
        {
            return Ok(true);
        }
        Ok(hash_file(path)? == *hash)
    }

    /// Puts a file at `to`, replacing what is there: a hard link if possible,
    /// else a reflink, else a copy. [`check`](Self::check) it first.
    pub fn place(&self, hash: &FileHash, to: &Path) -> Result<Placed, Error> {
        self.place_with(hash, to, |from, to| fs::hard_link(from, to))
    }

    fn place_with(
        &self,
        hash: &FileHash,
        to: &Path,
        link: impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> Result<Placed, Error> {
        let from = self.path(hash);
        if !self.contains(hash) {
            return Err(Error::Missing { hash: *hash });
        }
        let folder = create_parent(to)?;
        // Dropping it also matters after a rename: between two links to the
        // same file, that does nothing and leaves both.
        let part = Temp(unique(folder));
        let placed = match link(&from, &part.0) {
            Ok(()) => Placed::Linked,
            Err(_) => {
                reflink_copy::reflink_or_copy(&from, &part.0).map_err(|e| file_error(to, e))?;
                Placed::Copied
            }
        };
        fs::rename(&part.0, to).map_err(|e| file_error(to, e))?;
        Ok(placed)
    }

    /// What a jar in the store says about itself. Each is only read once.
    pub fn jar(&self, hash: &FileHash) -> Result<Jar, Error> {
        let cache = sharded(&self.jars, hash);
        let cached = fs::read(&cache).ok().and_then(|b| serde_json::from_slice::<Cached>(&b).ok());
        if let Some(cached) = cached.filter(|c| c.format == JAR_FORMAT) {
            return Ok(cached.meta.map_or(Jar::NoMetadata, Jar::Read));
        }
        // Or a damaged one's metadata would be kept under this hash.
        match self.check(hash)? {
            Health::Good => {}
            Health::Missing => return Err(Error::Missing { hash: *hash }),
            Health::Damaged => return Err(Error::Damaged { hash: *hash }),
        }
        let path = self.path(hash);
        let file = File::open(&path).map_err(|e| file_error(&path, e))?;
        let jar = read_jar(io::BufReader::new(file))
            .map_err(|source| Error::Jar { hash: *hash, source })?;
        let cached = Cached { format: JAR_FORMAT, meta: jar.meta().cloned() };
        if let Ok(json) = serde_json::to_vec(&cached) {
            self.write_cache(&cache, &json);
        }
        Ok(jar)
    }

    /// Everything written with this can be worked out again, so failing to
    /// doesn't matter.
    fn write_cache(&self, to: &Path, bytes: &[u8]) {
        let part = Temp(self.incoming());
        if create_parent(to).is_ok() && fs::write(&part.0, bytes).is_ok() {
            let _ = fs::rename(&part.0, to);
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cached {
    format: u32,
    meta: Option<JarMeta>,
}

/// A file deleted when this is dropped, if it's still there.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn file_error(path: &Path, source: io::Error) -> Error {
    Error::File { path: path.to_owned(), source }
}

fn sharded(folder: &Path, hash: &FileHash) -> PathBuf {
    let hex = hash.to_hex();
    folder.join(&hex[..2]).join(&hex[2..])
}

fn unique(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    folder.join(format!(".sunset-{}-{now:x}-{count}.part", std::process::id()))
}

fn create_parent(path: &Path) -> Result<&Path, Error> {
    let folder = path.parent().unwrap_or(Path::new(""));
    if !folder.as_os_str().is_empty() {
        fs::create_dir_all(folder).map_err(|e| file_error(folder, e))?;
    }
    Ok(folder)
}

/// A file's size and modification time. None if they can't be had, and then it
/// is read every time.
fn stamp(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{} {}", meta.len(), modified.as_nanos()))
}

/// The hash of a file anywhere.
pub fn hash_file(path: &Path) -> Result<FileHash, Error> {
    let found = File::open(path).and_then(|mut f| hash_into(&mut f, &mut io::sink()));
    found.map_err(|e| file_error(path, e))
}

fn hash_into(from: &mut impl Read, to: &mut impl Write) -> io::Result<FileHash> {
    let mut hasher = Sha512::new();
    let mut buffer = vec![0; 64 << 10];
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(FileHash::from_bytes(hasher.finalize().into()));
        }
        hasher.update(&buffer[..n]);
        to.write_all(&buffer[..n])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without hard links, so that writing to the instance's file leaves the
    /// store's alone.
    #[test]
    fn falls_back_to_a_reflink_or_copy() {
        let dir = std::env::temp_dir().join(format!("sunset-fallback-{}", std::process::id()));
        let store = Store::open(&dir).unwrap();
        let source = dir.join("source");
        fs::write(&source, "hello").unwrap();
        let hash = store.import(&source).unwrap();
        let to = dir.join("mods/a.jar");
        let fails = |_: &Path, _: &Path| Err(io::Error::from(ErrorKind::CrossesDevices));
        for _ in 0..2 {
            assert_eq!(store.place_with(&hash, &to, fails).unwrap(), Placed::Copied);
            assert_eq!(fs::read(&to).unwrap(), b"hello");
            fs::write(&to, "other").unwrap();
            assert_eq!(fs::read(store.path(&hash)).unwrap(), b"hello");
        }
        assert_eq!(fs::read_dir(dir.join("mods")).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
