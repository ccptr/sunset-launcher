// SPDX-License-Identifier: GPL-2.0-or-later
use std::any::Any;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;

use sunset_instance::InstanceId;
use sunset_launch::{Console, Line};
use sunset_net::Cancel;

use crate::question::{self, Ask, Question};
use crate::update::UnreadablePack;

/// Work for the launcher (checks, updates, installs, launches, imports), done on a
/// small pool of threads. Two jobs for the same instance never run at once: the
/// second waits until the first has finished. Another launcher is kept out by
/// claiming the instance (`sunset_instance::Claim`).
pub struct Jobs {
    shared: Arc<Shared>,
}

/// What a job tells whoever started it, on the job's own thread.
pub type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobId(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub job: JobId,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    /// Another job is working on the same instance, and this one starts after it.
    Waiting,
    Started,
    /// What it's doing now.
    Step(Step),
    /// How many of the step's files are done.
    Progress {
        done: usize,
        of: usize,
    },
    /// A pack version can't be read, and the update goes on without it.
    UnreadablePack(UnreadablePack),
    /// A file only a person can download was found where it was downloaded to,
    /// and copied into the store. `left` are still wanted; when none are, the
    /// job no longer waits for an answer to [`Question::Downloads`].
    PickedUp {
        name: String,
        from: PathBuf,
        left: usize,
    },
    /// It waits for an answer. A copy that is kept, in a log of events say,
    /// keeps it waiting until it is answered or the job is cancelled.
    Question(Question),
    /// The account's sign-in has expired, and the job waits until Prism
    /// Launcher has renewed it. Opening Prism does that.
    Expired {
        name: String,
    },
    /// The game has started. Cancelling the job now ends it: a server is sent
    /// `stop`, and is ended if it hasn't stopped 90 seconds later.
    Running {
        pid: u32,
        /// What it prints is written there.
        log: PathBuf,
        /// A server's, which takes its commands, as if they were typed.
        console: Option<Console>,
    },
    /// What the game printed, without the access token.
    Line(Line),
    /// The game has ended. An update may still be made after it.
    Exited(ExitStatus),
    /// Its result can be taken from its [`JobHandle`].
    Finished,
}

/// A step of an update or a launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Getting a session for the account.
    SigningIn,
    /// Taking in the jars the user put in `mods/`.
    Importing,
    /// Finding out which versions there are.
    Fetching,
    Resolving,
    /// Getting files into the store.
    Downloading,
    BackingUp,
    Committing,
    /// Making `mods/` and the other folders what the lock says.
    Assembling,
    /// Checking that the game's files and Java are there. Those that aren't
    /// are downloaded, with `Downloading` and `Progress`.
    Preparing,
    /// Putting a server's files in a folder of its own, the game's last, with
    /// `Progress`.
    Exporting,
    /// Reading files, to tell whether they are as they should be, with
    /// `Progress`.
    Checking,
}

/// Given to a job while it runs.
pub struct JobCtx {
    id: JobId,
    cancel: Cancel,
    on_event: OnEvent,
}

/// A job that has been started. Dropping it leaves the job running.
#[derive(Debug)]
pub struct JobHandle<T> {
    id: JobId,
    cancel: Cancel,
    result: mpsc::Receiver<Result<T, Panicked>>,
}

/// The job stopped with a bug, which the message describes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the job stopped because of a bug: {0}")]
pub struct Panicked(pub String);

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Queued>,
    /// Instances a job is working on.
    busy: HashSet<InstanceId>,
    /// Nothing more is queued; the workers end once the queue is empty.
    closed: bool,
}

struct Queued {
    instance: Option<InstanceId>,
    run: Box<dyn FnOnce() + Send>,
}

impl Jobs {
    pub fn new(workers: usize) -> Self {
        let shared = Arc::new(Shared::default());
        for n in 0..workers.max(1) {
            let shared = shared.clone();
            let thread = thread::Builder::new().name(format!("sunset-job-{n}"));
            // As `thread::spawn` would.
            thread.spawn(move || shared.work()).expect("can't start a thread for jobs");
        }
        Self { shared }
    }

    /// Runs `work` once a worker is free and, if it's for an instance, no other
    /// job is working on that one.
    pub fn spawn<T: Send + 'static>(
        &self,
        instance: Option<InstanceId>,
        on_event: impl Fn(Event) + Send + Sync + 'static,
        work: impl FnOnce(&JobCtx) -> T + Send + 'static,
    ) -> JobHandle<T> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = JobId(NEXT.fetch_add(1, Ordering::Relaxed));
        let cancel = Cancel::new();
        let (tx, result) = mpsc::sync_channel(1);
        let on_event: OnEvent = Arc::new(on_event);
        let ctx = JobCtx { id, cancel: cancel.clone(), on_event: on_event.clone() };
        let run = move || {
            ctx.send(EventKind::Started);
            let outcome = catch_unwind(AssertUnwindSafe(|| work(&ctx)));
            // Whoever started it may have stopped waiting.
            let _ = tx.send(outcome.map_err(|panic| Panicked(message(&*panic))));
            ctx.send(EventKind::Finished);
        };
        let waits = instance.as_ref().is_some_and(|instance| {
            let state = self.shared.lock();
            state.busy.contains(instance)
                || state.queue.iter().any(|queued| queued.instance.as_ref() == Some(instance))
        });
        // Before it's queued, so that it comes before `Started`, and without the
        // lock, in case `on_event` starts a job.
        if waits {
            on_event(Event { job: id, kind: EventKind::Waiting });
        }
        self.shared.lock().queue.push_back(Queued { instance, run: Box::new(run) });
        self.shared.changed.notify_all();
        JobHandle { id, cancel, result }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.changed.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while holding it, but a job's panic is no reason to stop.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        while let Some(job) = self.next() {
            // The job's own panic is caught inside; this is one of `on_event`'s,
            // which mustn't leave the instance busy.
            let _ = catch_unwind(AssertUnwindSafe(job.run));
            if let Some(instance) = job.instance {
                self.lock().busy.remove(&instance);
                self.changed.notify_all();
            }
        }
    }

    /// The first queued job that can start, once there is one. `None` once there
    /// will be none.
    fn next(&self) -> Option<Queued> {
        let mut state = self.lock();
        loop {
            let free = |queued: &Queued| {
                queued.instance.as_ref().is_none_or(|instance| !state.busy.contains(instance))
            };
            if let Some(at) = state.queue.iter().position(free) {
                let job = state.queue.remove(at)?;
                if let Some(instance) = &job.instance {
                    state.busy.insert(instance.clone());
                }
                return Some(job);
            }
            if state.closed && state.queue.is_empty() {
                return None;
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl JobCtx {
    pub fn id(&self) -> JobId {
        self.id
    }

    /// Set when whoever started the job wants it to stop.
    pub fn cancel(&self) -> &Cancel {
        &self.cancel
    }

    pub fn send(&self, kind: EventKind) {
        (self.on_event)(Event { job: self.id, kind });
    }

    /// Sends as [`send`](Self::send) does, from anywhere.
    pub(crate) fn sender(&self) -> impl Fn(EventKind) + Send + Sync + 'static {
        let (job, on_event) = (self.id, self.on_event.clone());
        move |kind| on_event(Event { job, kind })
    }

    /// Asks whoever started the job, and waits. `None` if they didn't answer, or
    /// the job was cancelled.
    pub(crate) fn ask<T, A: Send + 'static>(
        &self,
        about: impl Into<Arc<T>>,
        question: fn(Ask<T, A>) -> Question,
    ) -> Option<A> {
        question::ask(&self.cancel, about.into(), |ask| {
            self.send(EventKind::Question(question(ask)));
        })
    }
}

impl<T> JobHandle<T> {
    pub fn id(&self) -> JobId {
        self.id
    }

    /// Asks the job to stop. It still finishes, usually with an error.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// What asks it to stop, for whoever can't hold on to the handle, such as
    /// something that waits for Ctrl-C.
    pub fn canceller(&self) -> Cancel {
        self.cancel.clone()
    }

    /// Waits for the job to finish.
    pub fn wait(self) -> Result<T, Panicked> {
        // The job always sends one, unless its thread was killed.
        self.result.recv().unwrap_or_else(|_| Err(Panicked("it never finished".into())))
    }

    /// Its result, if it has finished. There is only one: after that, `None`.
    pub fn try_wait(&self) -> Option<Result<T, Panicked>> {
        self.result.try_recv().ok()
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "job {}", self.0)
    }
}

fn message(panic: &(dyn Any + Send)) -> String {
    match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(message), _) => (*message).to_owned(),
        (_, Some(message)) => message.clone(),
        _ => "a panic without a message".to_owned(),
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn id(name: &str) -> Option<InstanceId> {
        Some(name.parse().unwrap())
    }

    /// The events, as they come.
    fn events() -> (impl Fn(Event) + Send + Sync + Clone + 'static, mpsc::Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let tx = Arc::new(Mutex::new(tx));
        (move |event| tx.lock().unwrap().send(event).unwrap(), rx)
    }

    #[test]
    fn a_job_gives_its_result() {
        let jobs = Jobs::new(1);
        let (on_event, rx) = events();
        let job = jobs.spawn(None, on_event, |ctx| ctx.id());
        let id = job.id();
        assert_eq!(job.wait(), Ok(id));
        let kinds: Vec<_> = rx.iter().take(2).map(|event| (event.job, event.kind)).collect();
        assert_eq!(kinds, [(id, EventKind::Started), (id, EventKind::Finished)]);
    }

    #[test]
    fn one_job_at_a_time_for_an_instance() {
        let jobs = Jobs::new(2);
        let (release, held) = mpsc::channel::<()>();
        let (on_event, rx) = events();
        let order = Arc::new(Mutex::new(Vec::new()));
        let log = |name: &'static str| {
            let order = order.clone();
            move |_: &JobCtx| order.lock().unwrap().push(name)
        };
        let first = jobs.spawn(id("a"), on_event.clone(), {
            let log = log("first");
            move |ctx| {
                held.recv().unwrap();
                log(ctx);
            }
        });
        let second = jobs.spawn(id("a"), on_event, log("second"));
        let event = rx.iter().find(|event| event.job == second.id()).unwrap();
        assert_eq!(event.kind, EventKind::Waiting);
        // Queued after the second, but for another instance, so it goes first.
        jobs.spawn(id("b"), |_| {}, log("other")).wait().unwrap();
        assert_eq!(*order.lock().unwrap(), ["other"]);
        release.send(()).unwrap();
        second.wait().unwrap();
        first.wait().unwrap();
        assert_eq!(*order.lock().unwrap(), ["other", "first", "second"]);
    }

    #[test]
    fn a_panic_is_an_error_and_frees_the_instance() {
        let jobs = Jobs::new(1);
        let job = jobs.spawn(id("a"), |_| {}, |_| -> () { panic!("made up {}", 1) });
        assert_eq!(job.wait(), Err(Panicked("made up 1".into())));
        assert_eq!(jobs.spawn(id("a"), |_| {}, |_| 2).wait(), Ok(2));
    }

    #[test]
    fn a_panic_in_on_event_frees_the_instance() {
        let jobs = Jobs::new(1);
        let on_event = |event: Event| assert_ne!(event.kind, EventKind::Finished, "made up");
        assert_eq!(jobs.spawn(id("a"), on_event, |_| 1).wait(), Ok(1));
        assert_eq!(jobs.spawn(id("a"), |_| {}, |_| 2).wait(), Ok(2));
    }

    #[test]
    fn cancelling() {
        let jobs = Jobs::new(1);
        let (started, rx) = mpsc::channel();
        let job = jobs.spawn(
            None,
            |_| {},
            move |ctx| {
                let (tx, cancelled) = mpsc::channel();
                let _woken = ctx.cancel().on_cancel(move || tx.send(()).unwrap());
                started.send(()).unwrap();
                cancelled.recv().unwrap();
                "stopped"
            },
        );
        rx.recv().unwrap();
        assert_eq!(job.try_wait(), None);
        job.cancel();
        assert_eq!(job.wait(), Ok("stopped"));
    }

    #[test]
    fn queued_jobs_run_after_the_pool_is_dropped() {
        let jobs = Jobs::new(1);
        let handles: Vec<_> = (0..3).map(|n| jobs.spawn(id("a"), |_| {}, move |_| n)).collect();
        drop(jobs);
        let results: Vec<_> = handles.into_iter().map(|job| job.wait().unwrap()).collect();
        assert_eq!(results, [0, 1, 2]);
    }
}
