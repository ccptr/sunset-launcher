// SPDX-License-Identifier: GPL-2.0-or-later
//! Files only a person can download, as their authors wish: picked up from the
//! downloads folder as they come, by size and checksum, and copied into the
//! store (PLAN.md, CurseForge). The folder is watched, not looked at again and
//! again.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use notify::{Config, Event, EventKind as Change, EventKindMask, RecommendedWatcher, Watcher};
use notify::{RecursiveMode, event::AccessKind, event::AccessMode};
use sha1::{Digest, Sha1};
use sunset_net::Checksum;
use sunset_store::Store;
use sunset_types::{FileHash, Sha1Hash};

use crate::catalog::Fetch;
use crate::jobs::{EventKind, JobCtx};
use crate::question::{Ask, Question, Wanted};
use crate::{Launcher, ManualDownload, UpdateError};

/// Waits for `files` to be downloaded, and gives back their SHA-512s, in order,
/// once they are in the store. Those already in the downloads folder are taken
/// first, without asking. Nothing else changes.
pub(crate) fn pick_up(
    launcher: &Launcher,
    files: &[&Fetch],
    ctx: &JobCtx,
) -> Result<Vec<FileHash>, UpdateError> {
    let mut picker = Picker { store: launcher.store(), files, found: vec![None; files.len()] };
    let manual = || missing(files, &[]);
    let Some(folder) = launcher.dirs().downloads.clone() else {
        let why = "there is no downloads folder".to_owned();
        return Err(UpdateError::Unwatched { folder: None, why, files: manual() });
    };
    let unwatched = |e: &dyn std::fmt::Display, files| UpdateError::Unwatched {
        folder: Some(folder.clone()),
        why: e.to_string(),
        files,
    };

    // Watched before it's looked in, so that nothing comes in between unseen.
    let (tx, rx) = mpsc::channel();
    let changed = tx.clone();
    let on_change = move |event| drop(changed.send(Wake::Changed(event)));
    let kinds = EventKindMask::CREATE
        | EventKindMask::MODIFY_DATA
        | EventKindMask::MODIFY_NAME
        | EventKindMask::ACCESS_CLOSE;
    let config = Config::default().with_event_kinds(kinds);
    let mut watcher =
        RecommendedWatcher::new(on_change, config).map_err(|e| unwatched(&e, manual()))?;
    watcher.watch(&folder, RecursiveMode::NonRecursive).map_err(|e| unwatched(&e, manual()))?;
    let entries = fs::read_dir(&folder).map_err(|e| unwatched(&e, manual()))?;
    for entry in entries.flatten() {
        picker.look_at(&entry.path(), ctx)?;
    }

    if !picker.done() {
        let wanted = Wanted { files: picker.missing(), folder: folder.clone() };
        // Answered or dropped, it stops the wait.
        let stop = Stop(tx);
        let ask = Ask::new(Arc::new(wanted), move |_: Option<()>| drop(stop));
        ctx.send(EventKind::Question(Question::Downloads(ask)));
    }
    while !picker.done() {
        // Woken to see whether the job was cancelled, as questions are.
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Wake::Changed(Ok(event))) if matters(&event.kind) => {
                for path in &event.paths {
                    picker.look_at(path, ctx)?;
                }
            }
            Ok(Wake::Changed(Ok(_))) => {}
            Ok(Wake::Changed(Err(e))) => return Err(unwatched(&e, picker.missing())),
            Ok(Wake::Stop) | Err(RecvTimeoutError::Disconnected) => {
                return Err(UpdateError::ManualDownloads(picker.missing()));
            }
            Err(RecvTimeoutError::Timeout) if ctx.cancel().is_cancelled() => {
                return Err(UpdateError::Cancelled);
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    Ok(picker.found.into_iter().flatten().collect())
}

/// Those of `files` not `found`: all of them, if nothing is.
fn missing(files: &[&Fetch], found: &[Option<FileHash>]) -> Vec<ManualDownload> {
    let found = found.iter().copied().chain(std::iter::repeat(None));
    let missing = files.iter().zip(found).filter(|(_, found)| found.is_none());
    missing.filter_map(|(file, _)| file.manual()).collect()
}

enum Wake {
    Changed(notify::Result<Event>),
    /// The question was answered, or nobody can answer it.
    Stop,
}

/// Sends [`Wake::Stop`] once it's dropped.
struct Stop(Sender<Wake>);

impl Drop for Stop {
    fn drop(&mut self) {
        // The wait may be over.
        let _ = self.0.send(Wake::Stop);
    }
}

/// A file may have come, or have been written to the end. Opening and reading
/// one, as the picker does, doesn't count.
fn matters(kind: &Change) -> bool {
    match kind {
        Change::Access(AccessKind::Close(AccessMode::Write)) => true,
        Change::Access(_) | Change::Remove(_) => false,
        _ => true,
    }
}

struct Picker<'a> {
    store: &'a Store,
    files: &'a [&'a Fetch],
    /// Each file's SHA-512, once it's in the store.
    found: Vec<Option<FileHash>>,
}

impl Picker<'_> {
    fn done(&self) -> bool {
        self.found.iter().all(Option::is_some)
    }

    fn missing(&self) -> Vec<ManualDownload> {
        missing(self.files, &self.found)
    }

    /// Takes the file at `path` in, if it's one that is wanted. A file that
    /// isn't, or isn't whole yet, is left alone.
    fn look_at(&mut self, path: &Path, ctx: &JobCtx) -> Result<(), UpdateError> {
        let Ok(meta) = fs::metadata(path) else { return Ok(()) };
        let size = meta.len();
        let wanted =
            |(file, found): (&&Fetch, &Option<FileHash>)| found.is_none() && file.size == size;
        if !meta.is_file() || !self.files.iter().zip(&self.found).any(wanted) {
            return Ok(());
        }
        let Some((checksum, hash)) = self.copy_in(path, size)? else { return Ok(()) };
        let mut names = Vec::new();
        for (file, found) in self.files.iter().zip(&mut self.found) {
            if found.is_none() && file.size == size && file.checksum == checksum.of(file) {
                *found = Some(hash);
                names.push(file.name.clone());
            }
        }
        let left = self.found.iter().filter(|f| f.is_none()).count();
        for name in names {
            ctx.send(EventKind::PickedUp { name, from: path.to_owned(), left });
        }
        Ok(())
    }

    /// Copies the file into the store, if it's one that is wanted: it's the
    /// copy that is checked, as the file may change meanwhile.
    fn copy_in(&self, path: &Path, size: u64) -> Result<Option<(Sums, FileHash)>, UpdateError> {
        let copy = Part(self.store.incoming());
        let error = |source| sunset_store::Error::File { path: copy.0.clone(), source };
        if let Err(e) = fs::copy(path, &copy.0) {
            // Gone already, or not readable: not one to pick up.
            return match File::open(path) {
                Ok(_) => Err(error(e).into()),
                Err(_) => Ok(None),
            };
        }
        if fs::metadata(&copy.0).map_err(error)?.len() != size {
            return Ok(None);
        }
        let sha1 = sha1_of(&copy.0).map_err(error)?;
        let sha512 = sunset_store::hash_file(&copy.0)?;
        let sums = Sums { sha1, sha512 };
        if !self.files.iter().any(|f| f.size == size && f.checksum == sums.of(f)) {
            return Ok(None);
        }
        self.store.adopt(&copy.0, &sha512)?;
        // So it's found by its SHA-1 from then on, as a download is.
        self.store.keep_sha1(&sha1, &sha512);
        Ok(Some((sums, sha512)))
    }
}

/// A file's checksums, either of which a platform may give.
struct Sums {
    sha1: Sha1Hash,
    sha512: FileHash,
}

impl Sums {
    /// The one `file` is checked by.
    fn of(&self, file: &Fetch) -> Checksum {
        match file.checksum {
            Checksum::Sha1(_) => Checksum::Sha1(self.sha1),
            Checksum::Sha512(_) => Checksum::Sha512(self.sha512),
        }
    }
}

/// A copy in the store's `incoming/`, removed unless it's adopted.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn sha1_of(path: &Path) -> io::Result<Sha1Hash> {
    let mut file = File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0; 64 << 10];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(Sha1Hash::from_bytes(hasher.finalize().into()));
        }
        hasher.update(&buffer[..n]);
    }
}
