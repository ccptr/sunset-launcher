// SPDX-License-Identifier: GPL-2.0-or-later
//! Starting the game: putting everything it needs on disk, and running it.

mod context;
mod files;

use std::io;
use std::path::PathBuf;

use sunset_mojang::{Arch, Os, VersionError};
use sunset_net::BatchError;

pub use context::{LaunchCtx, LaunchEvent, Step};
pub use files::GameFiles;

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    Download(#[from] BatchError),
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error("{id}'s list of assets can't be read: {source}")]
    Assets { id: String, source: serde_json::Error },
    #[error("Mojang doesn't make Minecraft {id} for {os:?} on {arch:?}")]
    NoNatives { id: String, os: Os, arch: Arch },
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
}
