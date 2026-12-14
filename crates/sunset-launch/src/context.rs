// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};

use crate::LaunchError;

/// What preparing a launch works with.
pub struct LaunchCtx<'a> {
    pub net: &'a Client,
    pub cancel: &'a Cancel,
    pub on_event: &'a mut dyn FnMut(LaunchEvent),
    pub check: Check<'a>,
}

/// How closely what is on disk is looked at.
#[derive(Debug, Clone, Copy, Default)]
pub enum Check<'a> {
    /// What can be told without reading files: that each is there, with the
    /// right size. Files only get their names once they are checked, so that
    /// is enough unless something wrote to them since. What Mojang changes
    /// without renaming it is read all the same.
    #[default]
    Quick,
    /// All of it is read, and compared with its checksum or with what it was
    /// unpacked from, unless it's in `Checked` already, and what isn't as it
    /// should be is replaced. A file that can't be, as Windows won't replace
    /// one in use, is reported as [`LaunchEvent::Unreplaced`], and the rest are
    /// carried on with.
    Full(&'a Checked),
    /// As `Full`, but nothing is changed or downloaded: what isn't as it should
    /// be is only reported. What needs a file that is missing can't be checked,
    /// and is an error.
    Report(&'a Checked),
}

impl Check<'_> {
    /// Whether every file is read.
    pub fn reads_all(self) -> bool {
        !matches!(self, Self::Quick)
    }

    /// Whether what isn't as it should be is replaced.
    pub fn changes(self) -> bool {
        !matches!(self, Self::Report(_))
    }

    /// Whether `path` was read before, by an earlier check.
    pub(crate) fn done(self, path: &Path) -> bool {
        match self {
            Self::Quick => false,
            Self::Full(checked) | Self::Report(checked) => checked.has(path),
        }
    }

    /// Records that `path` was read, and is as it should be or was reported.
    pub(crate) fn did(self, path: &Path) {
        if let Self::Full(checked) | Self::Report(checked) = self {
            checked.add(path);
        }
    }
}

/// The files that full checks have read, so that the next one doesn't read
/// them again: those that instances share, checked for each of them.
#[derive(Debug, Default)]
pub struct Checked(Mutex<HashSet<PathBuf>>);

impl Checked {
    /// Whether `path` was read.
    pub fn has(&self, path: &Path) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).contains(path)
    }

    /// Records that `path` was read.
    pub fn add(&self, path: &Path) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(path.to_owned());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Version,
    Game,
    Assets,
    Java,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchEvent {
    /// Files are read, to tell whether they are as they should be. Only with
    /// [`Check::Full`]; `done` of them are.
    Checking { step: Step, done: usize, of: usize },
    /// Files are missing, and are downloaded now. `bytes` leaves out those whose
    /// size isn't known.
    Downloading { step: Step, files: usize, bytes: u64 },
    /// About one of them.
    Download(Event),
    /// A file that is there, but not as it should be. It's replaced, unless the
    /// check is [`Check::Report`].
    Damaged { step: Step, path: PathBuf },
    /// A file that isn't there. Only when all are read: otherwise it's only
    /// counted in `Downloading`.
    Missing { step: Step, path: PathBuf },
    /// A file that is missing or damaged, and couldn't be replaced. Only with
    /// [`Check::Full`]: otherwise that stops the launch.
    Unreplaced { step: Step, path: PathBuf, error: String },
}

impl LaunchCtx<'_> {
    pub(crate) fn send(&mut self, event: LaunchEvent) {
        (self.on_event)(event);
    }

    pub(crate) fn stop_if_cancelled(&self) -> Result<(), LaunchError> {
        match self.cancel.is_cancelled() {
            true => Err(BatchError { index: None, error: Error::Cancelled }.into()),
            false => Ok(()),
        }
    }

    /// Downloads those that aren't as they should be: that aren't there with
    /// the right size, or when all are read or `always_read`, that don't match
    /// their checksums. Needs no network if all of them are.
    pub(crate) fn fetch(
        &mut self,
        step: Step,
        files: Vec<Download>,
        always_read: bool,
    ) -> Result<(), LaunchError> {
        self.stop_if_cancelled()?;
        let check = self.check;
        let mut bad = Vec::new();
        let of = files.len();
        for (done, file) in files.into_iter().enumerate() {
            if check.reads_all() {
                self.stop_if_cancelled()?;
                self.send(LaunchEvent::Checking { step, done, of });
            }
            if check.done(&file.to) {
                continue;
            }
            let good = match always_read || check.reads_all() {
                true => file.is_intact(),
                false => file.is_there(),
            };
            if good {
                check.did(&file.to);
                continue;
            }
            let path = file.to.clone();
            match exists(&path) {
                true => self.send(LaunchEvent::Damaged { step, path }),
                false if check.reads_all() => self.send(LaunchEvent::Missing { step, path }),
                false => {}
            }
            bad.push(file);
        }
        if check.reads_all() && of > 0 {
            self.send(LaunchEvent::Checking { step, done: of, of });
        }
        if !check.changes() {
            bad.iter().for_each(|file| check.did(&file.to));
            return Ok(());
        }
        if bad.is_empty() {
            return Ok(());
        }
        let bytes = bad.iter().filter_map(|file| file.size).sum();
        self.send(LaunchEvent::Downloading { step, files: bad.len(), bytes });
        loop {
            let mut finished = vec![false; bad.len()];
            let on_event = |event| {
                if let Event::Finished { index } = event {
                    finished[index] = true;
                }
                (self.on_event)(LaunchEvent::Download(event));
            };
            let failed = match download_all(self.net, &bad, self.cancel, on_event) {
                Ok(_) => {
                    bad.iter().for_each(|file| check.did(&file.to));
                    return Ok(());
                }
                Err(failed) => failed,
            };
            // One that can't be written where it goes is passed over, so that the
            // others are still repaired. Anything else stops them all.
            let (Check::Full(_), Some(index), Error::File { .. }) =
                (check, failed.index, &failed.error)
            else {
                return Err(failed.into());
            };
            let file = bad.remove(index);
            finished.remove(index);
            let error = failed.error.to_string();
            check.did(&file.to);
            self.send(LaunchEvent::Unreplaced { step, path: file.to, error });
            let mut finished = finished.into_iter();
            bad.retain(|file| {
                let done = finished.next().unwrap_or(false);
                if done {
                    check.did(&file.to);
                }
                !done
            });
            if bad.is_empty() {
                return Ok(());
            }
        }
    }
}

/// Whether there is anything at `path`, even a link that leads nowhere.
pub(crate) fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}
