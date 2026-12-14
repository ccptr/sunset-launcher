// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use sunset_types::{FileHash, Jar, JarMeta, Sha1Hash};

use crate::{Error, read_jar};

/// Raised when jars are read differently, so that they are read again.
const JAR_FORMAT: u32 = 2;

/// What [`Store::check`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Good,
    Missing,
    /// Its contents aren't what its name says: something wrote to it, or the disk
    /// is failing.
    Damaged,
}

/// `<data>/store` and the metadata kept about what is in it.
#[derive(Debug, Clone)]
pub struct Store {
    files: PathBuf,
    incoming: PathBuf,
    checked: PathBuf,
    /// What is worked out from files, kept: `meta/<kind>/ab/cdef…`.
    derived: PathBuf,
}

impl Store {
    pub fn open(data: &Path) -> Result<Self, Error> {
        let store = data.join("store");
        let store = Self {
            files: store.join("sha512"),
            incoming: store.join("incoming"),
            checked: store.join("checked"),
            derived: data.join("meta"),
        };
        for folder in [&store.files, &store.incoming, &store.checked, &store.derived] {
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
        // A good one stays, with what is recorded about it.
        if self.check(hash)? == Health::Good {
            return fs::remove_file(file).map_err(|e| file_error(file, e));
        }
        let to = self.path(hash);
        create_parent(&to)?;
        fs::rename(file, &to).map_err(|e| file_error(&to, e))
    }

    /// Copies a file into the store.
    pub fn import(&self, file: &Path) -> Result<FileHash, Error> {
        let from = File::open(file).map_err(|e| file_error(file, e))?;
        self.import_from(from).map_err(|e| match e {
            Error::Read(e) => file_error(file, e),
            e => e,
        })
    }

    /// Puts what `from` reads into the store. Its errors are [`Error::Read`].
    pub fn import_from(&self, from: impl Read) -> Result<FileHash, Error> {
        let mut from = Tagged { inner: from, failed: None };
        let part = Temp(self.incoming());
        let error = |e| file_error(&part.0, e);
        let mut to = File::create_new(&part.0).map_err(error)?;
        let hash = match hash_into(&mut from, &mut to) {
            Ok(hash) => hash,
            Err(e) => return Err(from.failed.take().map_or_else(|| error(e), Error::Read)),
        };
        // On disk before it gets its name, so a name never stands for half a file.
        to.sync_all().map_err(error)?;
        drop(to);
        self.adopt(&part.0, &hash)?;
        Ok(hash)
    }

    /// Whether a file is still what it was. It is only read if its [`Stamp`] isn't
    /// the one recorded when it was last found good. A damaged one is left where
    /// it is, as it may be the only copy; downloading it again replaces it.
    pub fn check(&self, hash: &FileHash) -> Result<Health, Error> {
        self.look(hash, true)
    }

    /// As [`check`](Self::check), but always reads all of it, whatever its
    /// stamp says: for what something may have written to while keeping its
    /// time, or a disk that is failing.
    pub fn verify(&self, hash: &FileHash) -> Result<Health, Error> {
        self.look(hash, false)
    }

    fn look(&self, hash: &FileHash, trust_stamp: bool) -> Result<Health, Error> {
        let path = self.path(hash);
        let before = match fs::metadata(&path) {
            Ok(_) => Stamp::of(&path),
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Health::Missing),
            Err(e) => return Err(file_error(&path, e)),
        };
        let record = sharded(&self.checked, hash);
        if trust_stamp {
            let recorded = fs::read_to_string(&record).ok().map(Stamp);
            if before.is_some() && before == recorded {
                return Ok(Health::Good);
            }
        }
        if hash_file(&path)? != *hash {
            if !trust_stamp {
                // So that `check` reads it too, until a good one replaces it.
                let _ = fs::remove_file(&record);
            }
            return Ok(Health::Damaged);
        }
        // Not if it was written to meanwhile.
        if let Some(stamp) = before.filter(|before| Stamp::of(&path).as_ref() == Some(before)) {
            self.write_cache(&record, stamp.0.as_bytes());
        }
        Ok(Health::Good)
    }

    /// Puts a file at `to`, replacing what is there: a reflink if possible, else
    /// a copy. Never a hard link, as whatever wrote to that would change the
    /// store's. [`check`](Self::check) it first. It isn't synced, which takes long
    /// for many files, so a power cut can leave half of it.
    pub fn place(&self, hash: &FileHash, to: &Path) -> Result<(), Error> {
        if !self.contains(hash) {
            return Err(Error::Missing { hash: *hash });
        }
        let part = Temp(unique(create_parent(to)?));
        let error = |e| file_error(to, e);
        reflink_copy::reflink_or_copy(self.path(hash), &part.0).map_err(error)?;
        let file = File::options().write(true).open(&part.0).map_err(error)?;
        // Some systems give it the time of the store's, which others may have.
        file.set_modified(SystemTime::now()).map_err(error)?;
        drop(file);
        fs::rename(&part.0, to).map_err(error)
    }

    /// What a jar in the store says about itself. Each is only read once.
    pub fn jar(&self, hash: &FileHash) -> Result<Jar, Error> {
        if let Some(meta) = self.derived::<Option<JarMeta>>("jars", hash, JAR_FORMAT) {
            return Ok(meta.map_or(Jar::NoMetadata, Jar::Read));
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
        self.keep_derived("jars", hash, JAR_FORMAT, &jar.meta());
        Ok(jar)
    }

    /// What was worked out from a file in the store and kept with
    /// [`keep_derived`](Self::keep_derived). `None` if nothing was, or it was
    /// worked out with another `format`.
    pub fn derived<T: DeserializeOwned>(
        &self,
        kind: &str,
        hash: &FileHash,
        format: u32,
    ) -> Option<T> {
        let bytes = fs::read(sharded(&self.derived.join(kind), hash)).ok()?;
        let kept: Derived<T> = serde_json::from_slice(&bytes).ok()?;
        (kept.format == format).then_some(kept.value)
    }

    /// Keeps what was worked out from a file, which then needn't be read again.
    /// `kind` says what it is, and `format` how it was worked out: it's raised
    /// whenever that changes.
    pub fn keep_derived<T: Serialize>(&self, kind: &str, hash: &FileHash, format: u32, value: &T) {
        if let Ok(json) = serde_json::to_vec(&Derived { format, value }) {
            self.write_cache(&sharded(&self.derived.join(kind), hash), &json);
        }
    }

    /// The file in the store whose SHA-1 is `sha1`, if one was downloaded by it
    /// and recorded with [`keep_sha1`](Self::keep_sha1). `None` if that file is
    /// no longer there.
    pub fn by_sha1(&self, sha1: &Sha1Hash) -> Option<FileHash> {
        let text = fs::read_to_string(self.sha1_path(sha1)).ok()?;
        let hash = FileHash::from_hex(text.trim()).ok()?;
        self.contains(&hash).then_some(hash)
    }

    /// Records that the file `hash` in the store has the SHA-1 `sha1`, for
    /// platforms that give no other hash.
    pub fn keep_sha1(&self, sha1: &Sha1Hash, hash: &FileHash) {
        self.write_cache(&self.sha1_path(sha1), hash.to_hex().as_bytes());
    }

    fn sha1_path(&self, sha1: &Sha1Hash) -> PathBuf {
        let hex = sha1.to_string();
        self.derived.join("sha1").join(&hex[..2]).join(&hex[2..])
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
struct Derived<T> {
    format: u32,
    value: T,
}

/// A reader that remembers its own error, to tell it from the writer's.
struct Tagged<R> {
    inner: R,
    failed: Option<io::Error>,
}

impl<R: Read> Read for Tagged<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|e| {
            let kind = e.kind();
            self.failed = Some(e);
            io::Error::from(kind)
        })
    }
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

/// A file's size and modification time, to tell later whether it was written to
/// without reading it. A program that restores the time isn't noticed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Stamp(String);

impl Stamp {
    /// How far apart two writes have to be to surely get different times: the
    /// coarsest are FAT's.
    const TICK: Duration = Duration::from_secs(2);

    /// None if it can't be had, or if the file was written to just now: another
    /// write might then get the same time. Such a file has to be read.
    pub fn of(path: &Path) -> Option<Self> {
        // Before looking at the file, so that its age is never overstated.
        let now = SystemTime::now();
        let meta = fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?;
        if now.duration_since(modified).ok()? <= Self::TICK {
            return None;
        }
        let modified = modified.duration_since(UNIX_EPOCH).ok()?;
        Some(Self(format!("{} {}", meta.len(), modified.as_nanos())))
    }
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
