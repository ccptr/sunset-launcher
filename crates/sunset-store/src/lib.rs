// SPDX-License-Identifier: GPL-2.0-or-later
//! The store every mod, pack file and resource pack is kept in once, under its
//! hash, and the metadata inside jars.

mod fabric;
mod jar;
mod store;

use std::io;
use std::path::PathBuf;

pub use jar::{JarError, read_jar};
pub use store::{Health, Stamp, Store, hash_file};
use sunset_types::FileHash;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{hash} isn't in the store")]
    Missing { hash: FileHash },
    #[error("{hash} has been changed in the store")]
    Damaged { hash: FileHash },
    #[error("{0}")]
    Read(io::Error),
    #[error("{hash}: {source}")]
    Jar { hash: FileHash, source: JarError },
}
