// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sunset_store::Store;
use sunset_types::{FORMAT, FileHash};

use crate::{Error, Instance, file};

/// `instance.placed`: the files the launcher placed in `game/`. A path has two
/// hashes while what is there is being replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    format: u32,
    #[serde(default, rename = "file", skip_serializing_if = "BTreeSet::is_empty")]
    files: BTreeSet<PlacedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PlacedFile {
    /// From `game/`, with forward slashes.
    pub path: String,
    pub hash: FileHash,
}

impl Placed {
    pub fn new(files: impl IntoIterator<Item = PlacedFile>) -> Self {
        Self { format: FORMAT, files: files.into_iter().collect() }
    }

    pub fn read(instance: &Instance) -> Result<Self, Error> {
        let placed = file::read_toml(&instance.placed_path())?;
        Ok(placed.unwrap_or_else(|| Self::new([])))
    }

    pub fn write(&self, instance: &Instance) -> Result<(), Error> {
        file::write(&instance.placed_path(), &toml::to_string(self)?)
    }

    pub fn and(&self, other: &Self) -> Self {
        Self::new(self.files.union(&other.files).cloned())
    }

    /// What was placed at `path`.
    pub fn hashes(&self, path: &str) -> impl Iterator<Item = FileHash> {
        self.files.iter().filter(move |f| f.path == path).map(|f| f.hash)
    }

    /// The hash of the file at `path`, if it's still as it was placed. `at` is
    /// the same path, in full.
    pub fn unchanged(
        &self,
        store: &Store,
        path: &str,
        at: &Path,
    ) -> Result<Option<FileHash>, Error> {
        for hash in self.hashes(path) {
            if store.is(&hash, at)? {
                return Ok(Some(hash));
            }
        }
        Ok(None)
    }
}
