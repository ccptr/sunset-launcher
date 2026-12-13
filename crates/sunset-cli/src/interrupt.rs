// SPDX-License-Identifier: GPL-2.0-or-later
//! Ctrl-C. The first cancels the job being followed, which then stops as it
//! would on its own: a server is sent `stop` and saves its world, and what it
//! prints until then is still logged. A second one, or one while a question
//! waits in the terminal and nothing has changed yet, leaves at once. While the
//! job waits for files to be downloaded, the first stops it waiting instead,
//! and the next counts as the first.

use std::io::{self, IsTerminal};
use std::process;
use std::sync::{Mutex, MutexGuard, PoisonError};

use sunset_net::Cancel;

/// What leaving at once exits with, as a shell does after Ctrl-C.
pub const EXIT: u8 = 130;

struct State {
    pressed: bool,
    /// The job being followed.
    job: Option<Cancel>,
    /// A question waits for a line in the terminal.
    asking: bool,
    /// Stops the job waiting for downloads.
    waiting: Option<Box<dyn FnOnce() + Send>>,
}

static STATE: Mutex<State> =
    Mutex::new(State { pressed: false, job: None, asking: false, waiting: None });

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// From then on, Ctrl-C is handled here.
pub fn catch() -> Result<(), ctrlc::Error> {
    ctrlc::set_handler(|| {
        let mut state = state();
        // Over a progress line, if there is one.
        let clear = if io::stderr().is_terminal() { "\r\x1b[K" } else { "" };
        if let Some(stop) = state.waiting.take().filter(|_| !state.pressed && !state.asking) {
            stop();
            eprintln!("{clear}Stopped waiting for the downloads.");
            return;
        }
        let job = state.job.clone().filter(|_| !state.pressed && !state.asking);
        state.pressed = true;
        let Some(job) = job else { process::exit(EXIT.into()) };
        job.cancel();
        eprintln!("{clear}Stopping. Ctrl-C again leaves at once.");
    })
}

/// Whether Ctrl-C was pressed.
pub fn pressed() -> bool {
    state().pressed
}

/// While it's kept, Ctrl-C cancels this job.
pub fn following(job: Cancel) -> Following {
    state().job = Some(job);
    Following
}

pub struct Following;

impl Drop for Following {
    fn drop(&mut self) {
        state().job = None;
    }
}

/// While it's kept, Ctrl-C leaves at once.
pub fn asking() -> Asking {
    state().asking = true;
    Asking
}

pub struct Asking;

impl Drop for Asking {
    fn drop(&mut self) {
        state().asking = false;
    }
}

/// While it's kept, the first Ctrl-C calls `stop`, instead of cancelling the
/// job.
pub fn waiting(stop: impl FnOnce() + Send + 'static) -> Waiting {
    state().waiting = Some(Box::new(stop));
    Waiting
}

pub struct Waiting;

impl Drop for Waiting {
    fn drop(&mut self) {
        // Outside the lock, as `stop` may drop what it holds.
        let stop = state().waiting.take();
        drop(stop);
    }
}
