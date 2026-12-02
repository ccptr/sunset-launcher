// SPDX-License-Identifier: GPL-2.0-or-later
//! Ties the launcher together: where its files are, its settings, and the jobs
//! that do its work, which front ends start and follow through events.

mod dirs;
mod jobs;
mod settings;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use dirs::Dirs;
pub use jobs::{Event, EventKind, JobCtx, JobHandle, JobId, Jobs, OnEvent, Panicked};
pub use settings::{Backups, Settings};
use sunset_instance::Instances;
use sunset_net::Client;
use sunset_store::Store;

/// How many jobs run at once.
const WORKERS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(
        "there is no home folder to keep the launcher's files in: set SUNSET_DATA_DIR and SUNSET_CONFIG_DIR"
    )]
    NoHome,
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{} can't be read: {why}", path.display())]
    Settings { path: PathBuf, why: String },
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
}

/// The launcher, opened. Clones share everything.
#[derive(Clone)]
pub struct Launcher {
    inner: Arc<Inner>,
}

struct Inner {
    dirs: Dirs,
    settings: Settings,
    net: Client,
    store: Store,
    instances: Instances,
    jobs: Jobs,
}

impl Launcher {
    /// Makes the data folder if it isn't there yet. `settings.toml` is read once,
    /// here.
    pub fn open(dirs: Dirs, net: Client) -> Result<Self, CoreError> {
        let settings = Settings::load(&dirs.settings())?;
        let store = Store::open(&dirs.data)?;
        let instances = Instances::open(&dirs.data)?;
        let jobs = Jobs::new(WORKERS);
        Ok(Self { inner: Arc::new(Inner { dirs, settings, net, store, instances, jobs }) })
    }

    pub fn dirs(&self) -> &Dirs {
        &self.inner.dirs
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    pub fn net(&self) -> &Client {
        &self.inner.net
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub fn instances(&self) -> &Instances {
        &self.inner.instances
    }

    pub fn jobs(&self) -> &Jobs {
        &self.inner.jobs
    }
}

fn file_error(path: &Path) -> impl FnOnce(io::Error) -> CoreError {
    let path = path.to_owned();
    |source| CoreError::File { path, source }
}
