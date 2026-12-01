// SPDX-License-Identifier: GPL-2.0-or-later
//! Starting the game: putting everything it needs on disk, and running it.

mod context;
mod file;
mod files;
mod java;

use std::io;
use std::path::PathBuf;

use sunset_mojang::{Arch, JavaError, Os, VersionError};
use sunset_net::BatchError;

pub use context::{LaunchCtx, LaunchEvent, Step};
pub use files::GameFiles;
pub use java::Java;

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
    #[error(transparent)]
    JavaFiles(#[from] JavaError),
    #[error("Mojang provides no Java ({component}) for this computer")]
    NoJava { component: String },
    #[error("there is no Java at {}", path.display())]
    OwnJava { path: PathBuf },
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
}
