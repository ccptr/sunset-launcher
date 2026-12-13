// SPDX-License-Identifier: GPL-2.0-or-later
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sunset_instance::{NotBackedUp, World};
use sunset_net::Cancel;
use sunset_resolve::Change;

use crate::{ManualDownload, WhenToUpdate};

/// Something only the user can decide. The job waits for an answer, which any
/// copy of the question can give. Once every copy is dropped unanswered, or the
/// job is cancelled, it stops, and nothing changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Question {
    /// The game version changes, so these worlds are backed up first. Answer
    /// with those not to back up.
    BackUp(Ask<Vec<World>, Vec<OsString>>),
    /// These worlds can't be backed up. Answer `true` to change the game version
    /// without backing them up.
    NotBackedUp(Ask<Vec<NotBackedUp>, bool>),
    /// A launch found this update. Answer with when to make it.
    Update(Ask<Change, WhenToUpdate>),
    /// The pack lets the player go without these: in an update, those that
    /// weren't asked about before. Answer with the ids of those to turn off.
    Optional(Ask<Vec<OptionalFile>, Vec<String>>),
    /// A server is made, and runs only once Minecraft's EULA, at this address,
    /// is accepted. Answer `true` to accept it; otherwise no server is made.
    Eula(Ask<String, bool>),
    /// These files' authors only let people download them, from their pages.
    /// The job watches the folder they are downloaded to, and picks each up as
    /// it comes ([`EventKind::PickedUp`](crate::EventKind::PickedUp)), until it
    /// has them all. Answer to stop waiting: then nothing changes.
    Downloads(Ask<Wanted, ()>),
}

/// Files that only a person can download, and where they are looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub files: Vec<ManualDownload>,
    pub folder: PathBuf,
}

/// A file of the pack's that the player can go without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalFile {
    /// What turns it off in `[pack] disabled`: a mod's key, or the path of
    /// another file.
    pub id: String,
    /// A mod's file name, or where another file goes.
    pub name: String,
    pub is_mod: bool,
    /// It's installed now, or will be unless it's turned off.
    pub on: bool,
}

/// A question about `T`, answered with an `A`.
pub struct Ask<T, A> {
    about: Arc<T>,
    reply: Arc<Reply<A>>,
}

/// What is done with the answer, or with `None` once every copy of the
/// question is dropped unanswered.
struct Reply<A>(Mutex<Option<OnAnswer<A>>>);

type OnAnswer<A> = Box<dyn FnOnce(Option<A>) + Send>;

impl<A> Reply<A> {
    fn take(&self) -> Option<OnAnswer<A>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl<A> Drop for Reply<A> {
    fn drop(&mut self) {
        if let Some(reply) = self.take() {
            reply(None);
        }
    }
}

impl<T, A> Ask<T, A> {
    /// Calls `reply` with the answer, or with `None` once every copy is
    /// dropped unanswered.
    pub(crate) fn new(about: Arc<T>, reply: impl FnOnce(Option<A>) + Send + 'static) -> Self {
        Self { about, reply: Arc::new(Reply(Mutex::new(Some(Box::new(reply))))) }
    }

    pub fn about(&self) -> &T {
        &self.about
    }

    /// Only the first answer counts.
    pub fn answer(&self, answer: A) {
        if let Some(reply) = self.reply.take() {
            reply(Some(answer));
        }
    }
}

/// Asks, and waits for the answer. `None` if there was none, or the job was
/// cancelled.
pub(crate) fn ask<T, A: Send + 'static>(
    cancel: &Cancel,
    about: Arc<T>,
    send: impl FnOnce(Ask<T, A>),
) -> Option<A> {
    let (tx, rx) = mpsc::sync_channel(1);
    // Dropping `tx` unanswered ends the wait. The job may have stopped waiting.
    send(Ask::new(about, move |answer| drop(answer.map(|answer| tx.send(answer)))));
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return Some(answer),
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

impl<T, A> Clone for Ask<T, A> {
    fn clone(&self) -> Self {
        Self { about: self.about.clone(), reply: self.reply.clone() }
    }
}

/// Copies of the same question are equal.
impl<T, A> PartialEq for Ask<T, A> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.reply, &other.reply)
    }
}

impl<T, A> Eq for Ask<T, A> {}

impl<T: fmt::Debug, A> fmt::Debug for Ask<T, A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Ask").field(&self.about).finish()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn asked(cancel: &Cancel, answer: impl FnOnce(Ask<(), u32>) + Send + 'static) -> Option<u32> {
        ask(cancel, Arc::new(()), |question| {
            thread::spawn(move || answer(question));
        })
    }

    #[test]
    fn the_first_answer_counts() {
        let cancel = Cancel::new();
        let answer = asked(&cancel, |q| {
            let copy = q.clone();
            copy.answer(1);
            q.answer(2);
        });
        assert_eq!(answer, Some(1));
    }

    #[test]
    fn unanswered_is_none() {
        assert_eq!(asked(&Cancel::new(), drop), None);
    }

    #[test]
    fn cancelling_stops_the_wait() {
        let cancel = Cancel::new();
        let (keep, kept) = mpsc::channel();
        let stop = cancel.clone();
        let answer = asked(&cancel, move |q| {
            keep.send(q).unwrap();
            stop.cancel();
        });
        assert_eq!(answer, None);
        drop(kept);
    }
}
