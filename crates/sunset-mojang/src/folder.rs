// SPDX-License-Identifier: GPL-2.0-or-later
use std::path::{Path, PathBuf};

use sunset_types::{FileName, Sha1Hash};

use crate::{FilePath, Platform};

/// Where what every instance shares goes, in Mojang's own layout: the game finds
/// its assets by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn version(&self, id: &FileName) -> PathBuf {
        self.versions(id, "json")
    }

    pub fn client(&self, id: &FileName) -> PathBuf {
        self.versions(id, "jar")
    }

    /// A version's dedicated server, as Mojang serves it.
    pub fn server(&self, id: &FileName) -> PathBuf {
        self.0.join("versions").join(id.as_str()).join(format!("{id}-server.jar"))
    }

    /// Where what a server jar has inside it is unpacked to, as `versions/` and
    /// `libraries/`. Servers since 1.18 come that way.
    pub fn unbundled(&self, id: &FileName) -> PathBuf {
        self.0.join("versions").join(id.as_str()).join("server")
    }

    fn versions(&self, id: &FileName, extension: &str) -> PathBuf {
        self.0.join("versions").join(id.as_str()).join(format!("{id}.{extension}"))
    }

    /// Where the natives of a version are extracted to, if it doesn't do that
    /// itself.
    pub fn natives(&self, id: &FileName, platform: &Platform) -> PathBuf {
        let (os, arch) = (platform.os.name(), platform.arch.name());
        self.0.join("versions").join(id.as_str()).join(format!("natives-{os}-{arch}"))
    }

    pub fn library(&self, path: &FilePath) -> PathBuf {
        path.below(&self.0.join("libraries"))
    }

    /// What the game is given as `${assets_root}`.
    pub fn assets(&self) -> PathBuf {
        self.0.join("assets")
    }

    pub fn asset_index(&self, id: &FileName) -> PathBuf {
        self.assets().join("indexes").join(format!("{id}.json"))
    }

    pub fn asset(&self, hash: &Sha1Hash) -> PathBuf {
        let hash = hash.to_string();
        self.assets().join("objects").join(&hash[..2]).join(hash)
    }

    pub fn log_config(&self, id: &FileName) -> PathBuf {
        self.assets().join("log_configs").join(id.as_str())
    }
}
