// SPDX-License-Identifier: GPL-2.0-or-later
use std::path::PathBuf;

use sunset_loader::Profile;
use sunset_mojang::{AssetIndex, Entry, Folder, Platform, VersionInfo};
use sunset_net::Download;

use crate::file::read;
use crate::{LaunchCtx, LaunchError, Step, natives};

/// A version whose files are on disk.
#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub version: VersionInfo,
    /// Where its natives are, if it doesn't extract them itself.
    pub natives: Option<PathBuf>,
}

/// What a version of the game consists of, apart from Java.
#[derive(Debug, Clone)]
pub struct GameFiles {
    pub folder: Folder,
    pub platform: Platform,
    pub entry: Entry,
    /// The loader's, if there is one.
    pub profile: Option<Profile>,
}

impl GameFiles {
    /// Makes sure all of it is on disk. What Mojang changes without renaming it
    /// is compared with its checksum, the rest only by size: it was checked when
    /// it was downloaded, and reading all of it would take seconds.
    pub fn prepare(&self, ctx: &mut LaunchCtx) -> Result<Game, LaunchError> {
        let version = self.version(ctx)?;
        ctx.fetch(Step::Game, version.configs(&self.folder), Download::is_intact)?;
        ctx.fetch(Step::Game, version.jars(&self.platform, &self.folder), Download::is_there)?;
        ctx.fetch(Step::Assets, self.assets(&version)?, Download::is_there)?;
        let natives = natives::prepare(&version, &self.platform, &self.folder)?;
        Ok(Game { version, natives })
    }

    fn version(&self, ctx: &mut LaunchCtx) -> Result<VersionInfo, LaunchError> {
        let file = self.entry.download(&self.folder);
        let path = file.to.clone();
        ctx.fetch(Step::Version, vec![file], Download::is_intact)?;
        let mut version = VersionInfo::parse(&read(&path)?)?;
        if !version.has_natives_for(&self.platform) {
            let Platform { os, arch, .. } = self.platform;
            return Err(LaunchError::NoNatives { id: version.id.to_string(), os, arch });
        }
        if let Some(profile) = &self.profile {
            profile.apply(&mut version);
        }
        Ok(version)
    }

    fn assets(&self, version: &VersionInfo) -> Result<Vec<Download>, LaunchError> {
        let id = &version.asset_index.id;
        let index = AssetIndex::parse(&read(&self.folder.asset_index(id))?)
            .map_err(|source| LaunchError::Assets { id: id.to_string(), source })?;
        Ok(index.files().iter().map(|file| file.download(&self.folder)).collect())
    }
}
