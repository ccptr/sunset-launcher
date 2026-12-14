// SPDX-License-Identifier: GPL-2.0-or-later
use std::path::{Path, PathBuf};

use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};

use crate::LaunchError;

/// What preparing a launch works with.
pub struct LaunchCtx<'a> {
    pub net: &'a Client,
    pub cancel: &'a Cancel,
    pub on_event: &'a mut dyn FnMut(LaunchEvent),
    pub check: Check,
}

/// How closely what is on disk is looked at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Check {
    /// What can be told without reading files: that each is there, with the
    /// right size. Files only get their names once they are checked, so that
    /// is enough unless something wrote to them since. What Mojang changes
    /// without renaming it is read all the same.
    #[default]
    Quick,
    /// All of it is read, and compared with its checksum or with what it was
    /// unpacked from. A file that can't be replaced, as Windows won't replace
    /// one in use, is reported as [`LaunchEvent::Unreplaced`], and the rest are
    /// carried on with.
    Full,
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
    /// A file that is there, but not as it should be. It's replaced.
    Damaged { step: Step, path: PathBuf },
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
    /// the right size, or with [`Check::Full`] or `always_read`, that don't match
    /// their checksums. Needs no network if all of them are.
    pub(crate) fn fetch(
        &mut self,
        step: Step,
        files: Vec<Download>,
        always_read: bool,
    ) -> Result<(), LaunchError> {
        self.stop_if_cancelled()?;
        let read = always_read || self.check == Check::Full;
        let mut bad = Vec::new();
        let of = files.len();
        for (done, file) in files.into_iter().enumerate() {
            if self.check == Check::Full {
                self.stop_if_cancelled()?;
                self.send(LaunchEvent::Checking { step, done, of });
            }
            let good = match read {
                true => file.is_intact(),
                false => file.is_there(),
            };
            if good {
                continue;
            }
            if exists(&file.to) {
                self.send(LaunchEvent::Damaged { step, path: file.to.clone() });
            }
            bad.push(file);
        }
        if self.check == Check::Full && of > 0 {
            self.send(LaunchEvent::Checking { step, done: of, of });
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
                Ok(_) => return Ok(()),
                Err(failed) => failed,
            };
            // One that can't be written where it goes is passed over, so that the
            // others are still repaired. Anything else stops them all.
            let (Check::Full, Some(index), Error::File { .. }) =
                (self.check, failed.index, &failed.error)
            else {
                return Err(failed.into());
            };
            let file = bad.remove(index);
            finished.remove(index);
            let error = failed.error.to_string();
            self.send(LaunchEvent::Unreplaced { step, path: file.to, error });
            let mut finished = finished.into_iter();
            bad.retain(|_| !finished.next().unwrap_or(false));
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
