// SPDX-License-Identifier: GPL-2.0-or-later
//! Instances on disk: their spec, their lock, and changing them so that a crash
//! leaves one either fully old or fully new.

mod assemble;
mod backup;
mod claim;
mod delete;
mod edit;
mod export;
mod file;
mod id;
mod instance;
mod nbt;
mod pack;
mod placed;
mod properties;
mod restore;
mod worlds;

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

pub use assemble::{Assembled, Assembly, Import, ImportedJar, SkippedJar, WhySkipped};
pub use backup::{Backup, NotBackedUp};
pub use claim::Claim;
pub use export::{make_portable, place_lock};
pub use id::{InstanceId, real};
pub use instance::{Instance, Instances, OURS};
pub use pack::{Kept, WhyKept};
pub use restore::{Current, Restored};
use sunset_store::{Health, Store};
use sunset_types::{FileHash, ModKey, PackPath};
pub use worlds::{UnsafeWorld, World};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Toml { path: PathBuf, source: Box<toml::de::Error> },
    #[error("{} was written by a newer launcher (format {format})", path.display())]
    Newer { path: PathBuf, format: u32 },
    #[error("{}", missing(.0))]
    Missing(InstanceId),
    /// Where a portable instance was to be made.
    #[error("{} is an instance already", .0.display())]
    Exists(PathBuf),
    /// Where a portable instance was to be made, which has a folder of that
    /// name that isn't the launcher's.
    #[error("{} has a folder {OURS}/ of its own, where the launcher would keep its files", .0.display())]
    Ours(PathBuf),
    #[error("{0} is being used by another launcher or job")]
    Busy(InstanceId),
    #[error("it was cancelled")]
    Cancelled,
    #[error("{0} has nothing to roll back to")]
    NothingToRollBackTo(InstanceId),
    /// What it was changed to doesn't make sense.
    #[error("{0}")]
    Invalid(Box<toml::de::Error>),
    #[error("can't be written as TOML: {0}")]
    Unwritable(#[from] toml::ser::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    #[error("{0} is active, but has no file")]
    NoFile(ModKey),
    #[error("{} of the instance's files are missing or damaged", .0.len())]
    BadFiles(Vec<BadFile>),
    /// Both can't be installed, on some file systems at least.
    #[error("the pack's {0} and {1} are in each other's place")]
    Overlap(PackPath, PackPath),
    #[error("a game has the world {} open", .0.display())]
    WorldOpen(OsString),
    #[error("{} of the worlds can't be backed up", .0.len())]
    NotBackedUp(Vec<NotBackedUp>),
    #[error("{} can't be restored: {why}", path.display())]
    BadBackup { path: PathBuf, why: io::Error },
    /// Where a server's world is said to be, which isn't in the server's folder.
    #[error(
        "server.properties has level-name={0:?}, which isn't the name of a folder: only a world \
         in the server's folder can be backed up"
    )]
    LevelName(String),
    #[error("server.properties has level-name={0:?}, which is where the launcher keeps its files")]
    LevelNameOurs(String),
}

fn missing(id: &InstanceId) -> String {
    match id.folder() {
        Some(folder) => format!("{} has no instance: no {OURS}/instance.toml", folder.display()),
        None => format!("there is no instance {id}"),
    }
}

/// A file that has to be downloaded again, or imported if it's a local one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadFile {
    pub key: ModKey,
    pub hash: FileHash,
    pub health: Health,
}

/// Checks all of them, so that everything that has to be downloaded again is
/// known at once.
fn check<'a>(
    store: &Store,
    wanted: impl IntoIterator<Item = (&'a ModKey, FileHash)>,
) -> Result<(), Error> {
    let mut bad = Vec::new();
    for (key, hash) in wanted {
        match store.check(&hash)? {
            Health::Good => {}
            health => bad.push(BadFile { key: key.clone(), hash, health }),
        }
    }
    match bad.is_empty() {
        true => Ok(()),
        false => Err(Error::BadFiles(bad)),
    }
}
