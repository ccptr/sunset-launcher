// SPDX-License-Identifier: GPL-2.0-or-later
//! `<data>/meta/`: copies of what the platforms said that launching needs, for
//! when there is no network (ARCHITECTURE.md, Network).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use sunset_net::Error;

/// The longest copy that is read. Mojang's version list is about 1 MB.
const MAX_COPY: u64 = 64 << 20;
/// How old an unfinished copy has to be for nobody to be writing it.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone)]
pub(crate) struct Meta {
    folder: PathBuf,
}

impl Meta {
    /// Removes what crashed launchers left unfinished.
    pub fn new(folder: PathBuf) -> Self {
        clean(&folder);
        Self { folder }
    }

    /// What `fetch` gets, which is kept. If the network or the platform is down,
    /// the copy kept last time, if there is one.
    pub fn fresh<T: Serialize + DeserializeOwned>(
        &self,
        name: &str,
        fetch: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        match fetch() {
            Ok(value) => {
                self.keep(name, &value);
                Ok(value)
            }
            Err(e) if e.is_offline() || e.is_transient() => self.copy(name).ok_or(e),
            Err(e) => Err(e),
        }
    }

    /// For what never changes: the copy if there is one, or else what `fetch`
    /// gets, which is kept.
    pub fn lasting<T: Serialize + DeserializeOwned, E>(
        &self,
        name: &str,
        fetch: impl FnOnce() -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        if let Some(value) = self.copy(name) {
            return Ok(Some(value));
        }
        let value = fetch()?;
        if let Some(value) = &value {
            self.keep(name, value);
        }
        Ok(value)
    }

    /// Replaces the copy whole. A copy that can't be written only means there
    /// is none offline, so that is no error.
    pub fn keep<T: Serialize>(&self, name: &str, value: &T) {
        let path = self.folder.join(name);
        let Some(folder) = path.parent() else { return };
        let part = part_path(folder);
        let written = fs::create_dir_all(folder).and_then(|()| {
            let mut file = File::create_new(&part)?;
            serde_json::to_writer(&mut file, value)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            fs::rename(&part, &path)
        });
        if written.is_err() {
            let _ = fs::remove_file(&part);
        }
    }

    /// `None` if there is none, or it can't be read.
    pub fn copy<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let file = File::open(self.folder.join(name)).ok()?;
        if file.metadata().ok()?.len() > MAX_COPY {
            return None;
        }
        serde_json::from_reader(std::io::BufReader::new(file)).ok()
    }
}

/// A path nothing else has, for a copy that isn't written yet.
fn part_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    folder.join(format!(".sunset-{}-{count}.part", std::process::id()))
}

fn clean(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            clean(&entry.path());
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(".sunset-") && name.ends_with(".part")) {
            continue;
        }
        let age = entry.metadata().and_then(|file| file.modified()).map(|time| time.elapsed());
        if matches!(age, Ok(Ok(age)) if age >= ABANDONED) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let name = format!("sunset-core-meta-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            Self(path)
        }

        fn meta(&self) -> Meta {
            Meta::new(self.0.join("meta"))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn status(code: u16) -> Error {
        Error::Status { url: "made up".into(), code, message: String::new() }
    }

    #[test]
    fn a_platform_that_is_down_gives_the_copy() {
        let dir = Dir::new("down");
        let meta = dir.meta();
        assert!(meta.fresh::<u32>("a/b.json", || Err(status(503))).is_err());
        assert_eq!(meta.fresh("a/b.json", || Ok(1)).unwrap(), 1);
        assert_eq!(meta.fresh("a/b.json", || Ok(2)).unwrap(), 2);
        assert_eq!(meta.fresh::<u32>("a/b.json", || Err(status(503))).unwrap(), 2);
        // An answer that isn't a failure of the network is no reason for the copy.
        assert!(meta.fresh::<u32>("a/b.json", || Err(status(404))).is_err());
        let left: Vec<_> = fs::read_dir(dir.0.join("meta/a")).unwrap().collect();
        assert_eq!(left.len(), 1);
    }

    #[test]
    fn what_lasts_is_only_fetched_once() {
        let dir = Dir::new("lasting");
        let meta = dir.meta();
        let fetched = Cell::new(0);
        let fetch = |value: Option<u32>| {
            fetched.set(fetched.get() + 1);
            Ok::<_, ()>(value)
        };
        assert_eq!(meta.lasting("p.json", || fetch(None)), Ok(None));
        assert_eq!(meta.lasting("p.json", || fetch(Some(3))), Ok(Some(3)));
        assert_eq!(meta.lasting("p.json", || fetch(Some(4))), Ok(Some(3)));
        assert_eq!(fetched.get(), 2);
    }

    #[test]
    fn a_damaged_copy_is_none() {
        let dir = Dir::new("damaged");
        let meta = dir.meta();
        meta.keep("x.json", &5u32);
        fs::write(dir.0.join("meta/x.json"), "{").unwrap();
        assert_eq!(meta.copy::<u32>("x.json"), None);
        assert_eq!(meta.lasting("x.json", || Ok::<_, ()>(Some(6))), Ok(Some(6)));
        assert_eq!(meta.copy::<u32>("x.json"), Some(6));
    }
}
