// SPDX-License-Identifier: GPL-2.0-or-later
//! Instances on disk: their spec, their lock, and changing them so that a crash
//! leaves one either fully old or fully new.

mod claim;
mod edit;
mod file;
mod id;
mod instance;

use std::io;
use std::path::PathBuf;

pub use claim::Claim;
pub use id::InstanceId;
pub use instance::{Instance, Instances};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{}: {source}", path.display())]
    Toml { path: PathBuf, source: Box<toml::de::Error> },
    #[error("{} was written by a newer launcher (format {format})", path.display())]
    Newer { path: PathBuf, format: u32 },
    #[error("there is no instance {0}")]
    Missing(InstanceId),
    #[error("{0} is being used by another launcher or job")]
    Busy(InstanceId),
    #[error("{0} has nothing to roll back to")]
    NothingToRollBackTo(InstanceId),
    /// What it was changed to doesn't make sense.
    #[error("{0}")]
    Invalid(Box<toml::de::Error>),
    #[error("can't be written as TOML: {0}")]
    Unwritable(#[from] toml::ser::Error),
}
