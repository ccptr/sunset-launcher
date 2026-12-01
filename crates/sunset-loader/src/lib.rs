// SPDX-License-Identifier: GPL-2.0-or-later
//! Mod loaders: which versions there are, and what each one changes about a
//! version of the game. It downloads no jars; those are among the version's
//! libraries afterwards.

mod fabric;
mod profile;

use sunset_net::Error;

pub use fabric::{Fabric, FabricVersions};
pub use profile::{Profile, ProfileLibrary};

#[derive(Debug, thiserror::Error)]
pub enum LoaderError {
    #[error(transparent)]
    Net(#[from] Error),
    #[error("{url} is for Minecraft {got}")]
    OtherGame { url: String, got: String },
    #[error("{url} isn't a checksum")]
    BadChecksum { url: String },
}
