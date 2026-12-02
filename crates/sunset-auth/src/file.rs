// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use crate::AuthError;

pub fn error(path: &Path) -> impl FnOnce(io::Error) -> AuthError {
    move |source| AuthError::File { path: path.to_owned(), source }
}

/// At most `limit` bytes of it. `None` if there is no such file.
pub fn read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, AuthError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(error(path)(e)),
    };
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).map_err(error(path))?;
    Ok(Some(bytes))
}

/// Writes a file whole: whatever happens, it has its old contents or these.
pub fn write(path: &Path, text: &str) -> Result<(), AuthError> {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(error(folder))?;
    let part = part_path(folder);
    let written = try_write(&part, path, text);
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written.map_err(error(path))
}

fn try_write(part: &Path, path: &Path, text: &str) -> io::Result<()> {
    let mut file = File::create_new(part)?;
    file.write_all(text.as_bytes())?;
    // On disk before it gets its name, so a name never stands for half a file.
    file.sync_all()?;
    drop(file);
    fs::rename(part, path)
}

/// A path nothing else has, for something that isn't finished.
fn part_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    folder.join(format!(".sunset-{}-{now:x}-{count}.part", std::process::id()))
}
