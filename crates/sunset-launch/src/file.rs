// SPDX-License-Identifier: GPL-2.0-or-later
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;
use std::{fs, io};

use crate::LaunchError;

pub fn error(path: &Path) -> impl FnOnce(io::Error) -> LaunchError {
    move |source| LaunchError::File { path: path.to_owned(), source }
}

pub fn read(path: &Path) -> Result<Vec<u8>, LaunchError> {
    fs::read(path).map_err(error(path))
}

/// A path nothing else has, for something that isn't finished.
pub fn part_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    folder.join(format!(".sunset-{}-{now:x}-{count}.part", std::process::id()))
}
