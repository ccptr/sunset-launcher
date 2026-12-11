// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::File;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sunset_store::{Stamp, hash_file};
use sunset_types::{FORMAT, FileHash};

use crate::{Error, Instance, file};

/// `instance.placed`: the files the launcher placed in `game/`. A path has two
/// hashes while what is there is being replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    format: u32,
    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    files: Vec<PlacedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacedFile {
    /// From `game/`, with forward slashes.
    pub path: String,
    pub hash: FileHash,
    /// What it had when it was last read and found to be as it was placed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<Stamp>,
}

impl PlacedFile {
    fn key(&self) -> (&str, &FileHash) {
        (&self.path, &self.hash)
    }
}

impl Placed {
    pub fn new(files: impl IntoIterator<Item = PlacedFile>) -> Self {
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort_by(|a, b| a.key().cmp(&b.key()));
        Self { format: FORMAT, files }
    }

    pub fn read(instance: &Instance) -> Result<Self, Error> {
        let placed = file::read_toml(&instance.placed_path())?;
        Ok(placed.unwrap_or_else(|| Self::new([])))
    }

    pub fn write(&self, instance: &Instance) -> Result<(), Error> {
        file::write(&instance.placed_path(), &toml::to_string(self)?)
    }

    /// With the files of `new`, whose stamps are the ones to go by.
    pub fn and(&self, new: &Self) -> Self {
        let old = self.files.iter().filter(|f| new.files.iter().all(|n| n.key() != f.key()));
        Self::new(old.chain(&new.files).cloned())
    }

    /// Makes the files whose stamps aren't in `old` last, or a power cut could
    /// leave half a file that has its stamp. By now that takes no time, as it was
    /// a while ago that they were placed. A stamp is dropped if that fails.
    pub fn sync_new(&mut self, old: &Self, game: &Path) {
        for file in self.files.iter_mut().filter(|f| f.stamp.is_some() && !old.files.contains(f)) {
            // Windows only syncs what is open for writing.
            let opened = File::options().write(true).open(game.join(&file.path));
            if opened.and_then(|f| f.sync_all()).is_err() {
                file.stamp = None;
            }
        }
    }

    /// To go by what is in the files alone.
    pub fn without_stamps(&self) -> Self {
        Self::new(self.files.iter().map(|f| PlacedFile { stamp: None, ..f.clone() }))
    }

    /// Where a file with this hash was placed.
    pub fn paths(&self, hash: FileHash) -> impl Iterator<Item = &str> {
        self.files.iter().filter(move |f| f.hash == hash).map(|f| f.path.as_str())
    }

    /// What was placed at `path`.
    pub fn hashes(&self, path: &str) -> impl Iterator<Item = FileHash> {
        self.files.iter().filter(move |f| f.path == path).map(|f| f.hash)
    }

    /// The file at `path`, if it's still as it was placed. `at` is the same path,
    /// in full. It is only read if its stamp isn't a listed one.
    pub fn unchanged(&self, path: &str, at: &Path) -> Result<Option<PlacedFile>, Error> {
        let listed: Vec<_> = self.files.iter().filter(|f| f.path == path).collect();
        if listed.is_empty() {
            return Ok(None);
        }
        let stamp = Stamp::of(at);
        if stamp.is_some()
            && let Some(file) = listed.iter().find(|f| f.stamp == stamp)
        {
            return Ok(Some((*file).clone()));
        }
        let hash = hash_file(at)?;
        // Not if it was written to meanwhile.
        let stamp = stamp.filter(|stamp| Stamp::of(at).as_ref() == Some(stamp));
        let file = listed.iter().find(|f| f.hash == hash);
        Ok(file.map(|f| PlacedFile { stamp, ..(*f).clone() }))
    }
}
