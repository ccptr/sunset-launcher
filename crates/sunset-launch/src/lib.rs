// SPDX-License-Identifier: GPL-2.0-or-later
//! Starting the game: putting everything it needs on disk, and running it.

mod context;
mod file;
mod files;
mod java;
mod jvm;
mod log;
mod natives;
mod process;
mod runtime;
mod server;
mod standalone;
mod template;

use std::io;
use std::path::PathBuf;

use sunset_mojang::{Arch, BadPath, JavaError, Os, VersionError};
use sunset_net::BatchError;
use zip::result::ZipError;

pub use context::{Check, Checked, LaunchCtx, LaunchEvent, Step};
pub use files::{Game, GameFiles};
pub use java::Java;
pub use jvm::JavaRuntime;
pub use log::{Line, LogEvent};
pub use process::{Console, RunningGame};
pub use runtime::{GameCommand, Prepared, Runtime};
pub use server::ServerJars;
pub use standalone::{FABRIC_JAR, FABRIC_PROPERTIES, JARS, Kept, SERVER_JAR, ServerFolder};
pub use sunset_types::{Session, Token};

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
    #[error("{} is Java {found}, but this version needs Java {needed} or newer", path.display())]
    OldJava { path: PathBuf, found: u32, needed: u32 },
    #[error("{}: {source}", jar.display())]
    Natives { jar: PathBuf, source: ZipError },
    #[error("{}: {source}", jar.display())]
    NativesPath { jar: PathBuf, source: BadPath },
    #[error("Java can't use {}: there is a separator in it", path.display())]
    Separator { path: PathBuf },
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{} isn't a server the launcher can start: {problem}", jar.display())]
    Server { jar: PathBuf, problem: String },
    #[error("only a server runs from a folder of its own")]
    NotAServer,
    #[error("Fabric's server profile names no fabric-loader jar")]
    NoLoaderJar,
    #[error("start.bat can't give Java {0:?}, as it has a quote or a line break in it")]
    Unquotable(String),
}
