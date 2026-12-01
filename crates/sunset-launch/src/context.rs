// SPDX-License-Identifier: GPL-2.0-or-later
use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};

use crate::LaunchError;

/// What preparing a launch works with.
pub struct LaunchCtx<'a> {
    pub net: &'a Client,
    pub cancel: &'a Cancel,
    pub on_event: &'a mut dyn FnMut(LaunchEvent),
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
    /// Files are missing, and are downloaded now. `bytes` leaves out those whose
    /// size isn't known.
    Downloading { step: Step, files: usize, bytes: u64 },
    /// About one of them.
    Download(Event),
}

impl LaunchCtx<'_> {
    /// Downloads those that aren't `good`. Needs no network if all of them are.
    pub(crate) fn fetch(
        &mut self,
        step: Step,
        mut files: Vec<Download>,
        good: fn(&Download) -> bool,
    ) -> Result<(), LaunchError> {
        if self.cancel.is_cancelled() {
            return Err(BatchError { index: None, error: Error::Cancelled }.into());
        }
        files.retain(|file| !good(file));
        if files.is_empty() {
            return Ok(());
        }
        let bytes = files.iter().filter_map(|file| file.size).sum();
        (self.on_event)(LaunchEvent::Downloading { step, files: files.len(), bytes });
        let on_event = |event| (self.on_event)(LaunchEvent::Download(event));
        download_all(self.net, &files, self.cancel, on_event)?;
        Ok(())
    }
}
