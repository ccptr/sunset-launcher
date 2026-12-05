// SPDX-License-Identifier: GPL-2.0-or-later
//! Giving an instance a loader, changing it, or taking it away, in its
//! `instance.toml`. The next update installs what it says.

use sunset_instance::Claim;
use sunset_types::{Loader, LoaderPolicy, LoaderSpec};

use crate::Launcher;
use crate::jobs::{EventKind, JobCtx, Step};

/// What the loader was, and is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderSet {
    pub old: Option<LoaderSpec>,
    pub new: Option<LoaderSpec>,
    /// How many mods the user added. They only run with a loader; without one
    /// they're kept, suspended.
    pub mods: usize,
    /// A rollback holds the instance, so no update installs this until it's
    /// resumed.
    pub held: bool,
}

impl LoaderSet {
    pub fn changed(&self) -> bool {
        self.old != self.new
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SetLoaderError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    /// Fabric couldn't be asked whether an exact version exists.
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("Fabric has no loader {0}")]
    NoVersion(String),
    #[error("{0} can't be installed yet")]
    NotYet(&'static str),
}

pub(crate) fn set_loader(
    launcher: &Launcher,
    claim: &Claim,
    loader: Option<LoaderSpec>,
    ctx: &JobCtx,
) -> Result<LoaderSet, SetLoaderError> {
    if let Some(loader) = &loader {
        match loader.kind {
            Loader::Fabric => {}
            Loader::NeoForge => return Err(SetLoaderError::NotYet("NeoForge")),
        }
        if let (LoaderPolicy::Exact, Some(version)) = (loader.policy, &loader.version) {
            ctx.send(EventKind::Step(Step::Fetching));
            if !launcher.sources().fabric()?.has(version) {
                return Err(SetLoaderError::NoVersion(version.clone()));
            }
        }
    }
    let held = claim.lock()?.is_some_and(|lock| lock.game.held);
    let mut old = None;
    let spec = claim.edit(|spec| old = std::mem::replace(&mut spec.loader, loader))?;
    Ok(LoaderSet { old, new: spec.loader, mods: spec.mods.len(), held })
}
