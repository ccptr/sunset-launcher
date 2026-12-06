// SPDX-License-Identifier: GPL-2.0-or-later
//! Modpack files, read into what a pack version installs. Modrinth's `.mrpack`
//! for now; CurseForge's zips will be read into the same model.

mod mrpack;

use std::io;

pub use mrpack::read_mrpack;
use sunset_types::{FileHash, FileName, GameVersionId, Loader, PackPath};
use zip::result::ZipError;

/// What one version of a pack installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub name: String,
    /// The pack's own version string.
    pub version: String,
    pub game: GameVersionId,
    /// None for a vanilla pack.
    pub loader: Option<PackLoader>,
    /// The jars it puts in `mods/`, by file name.
    pub mods: Vec<Entry<FileName>>,
    /// Everything else, by where it goes in `game/`.
    pub files: Vec<Entry<PackPath>>,
    /// What it has in `mods/` that isn't a jar there, such as a folder or a
    /// readme. The loader wouldn't read it, and `mods/` is the launcher's, so
    /// it's left out.
    pub left_out: Vec<String>,
}

/// The loader a pack was made with, and the version it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackLoader {
    pub kind: Loader,
    pub version: String,
}

/// A file a pack installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<P> {
    pub to: P,
    pub hash: FileHash,
    pub size: u64,
    pub origin: Origin,
    /// The pack lets the player go without it.
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// To be downloaded from any of these, in order.
    Download(Vec<String>),
    /// It was in the pack's file, and is in the store now.
    Included,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a readable pack: {0}")]
    Zip(#[from] ZipError),
    #[error("it has no modrinth.index.json")]
    NoIndex,
    #[error("modrinth.index.json: {0}")]
    Index(String),
    #[error("its format is version {0}, which this launcher doesn't know")]
    Format(u32),
    #[error("it's for {0:?}, not Minecraft")]
    NotMinecraft(String),
    #[error("it doesn't say which Minecraft it's for")]
    NoGame,
    #[error("it needs {0}, which this launcher can't install")]
    Loader(String),
    #[error("it names more than one loader")]
    Loaders,
    #[error("it puts a file at {0:?}, outside the instance or where not every system can")]
    Path(String),
    #[error("{0} has no SHA-512")]
    NoSha512(String),
    #[error("{path} would be downloaded from {url:?}, which isn't HTTPS")]
    NotHttps { path: String, url: String },
    #[error("{0} has nowhere to be downloaded from")]
    NoDownload(String),
    #[error("{0} is a link")]
    Link(String),
    /// Both can't be installed, on some file systems at least.
    #[error("its {0} and {1} are in each other's place")]
    Overlap(PackPath, PackPath),
    #[error("it unpacks to more than {} GiB", MAX_UNPACKED >> 30)]
    TooLarge,
    #[error("{name}: {source}")]
    Entry { name: String, source: io::Error },
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
}

/// What all the files a pack has inside it may unpack to together. Packs come
/// from anyone, so nothing in one is trusted to be small.
pub const MAX_UNPACKED: u64 = 8 << 30;
