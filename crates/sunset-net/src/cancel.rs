// SPDX-License-Identifier: GPL-2.0-or-later
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Tells work on other threads to stop. Clones share the same flag. What waits
/// for something else as well is woken through [`Cancel::on_cancel`], so it
/// doesn't have to look again and again.
#[derive(Debug, Clone, Default)]
pub struct Cancel {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    cancelled: AtomicBool,
    wakes: Mutex<Wakes>,
    /// Cancelling it cancels this one too.
    parent: Option<Arc<Inner>>,
}

#[derive(Default)]
struct Wakes {
    next: u64,
    list: Vec<(u64, Arc<Wake>)>,
}

/// Run at most once, by whichever cancel comes first.
type Wake = Mutex<Option<Box<dyn FnOnce() + Send>>>;

impl std::fmt::Debug for Wakes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wakes").field("waiting", &self.list.len()).finish()
    }
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// One that is also cancelled whenever `self` is.
    pub(crate) fn child(&self) -> Self {
        let inner = Inner { parent: Some(self.inner.clone()), ..Inner::default() };
        Self { inner: Arc::new(inner) }
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::Relaxed);
        // Run without the lock held, so that they may use this too.
        let wakes = std::mem::take(&mut self.inner.wakes().list);
        for (_, wake) in wakes {
            run(&wake);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.ancestry().any(|inner| inner.cancelled.load(Ordering::Relaxed))
    }

    /// Runs `wake` once this is cancelled, on the thread that cancels it, or at
    /// once if it already is; unless the returned guard is dropped first. Keep
    /// it short, such as sending to whatever is waiting.
    pub fn on_cancel(&self, wake: impl FnOnce() + Send + 'static) -> OnCancel {
        let wake: Arc<Wake> = Arc::new(Mutex::new(Some(Box::new(wake))));
        let at = self
            .ancestry()
            .map(|inner| {
                let mut wakes = inner.wakes();
                let id = wakes.next;
                wakes.next += 1;
                wakes.list.push((id, wake.clone()));
                (inner.clone(), id)
            })
            .collect();
        // A cancel that took the list before it was added to set the flag
        // first, under the same lock, so it's seen here.
        if self.is_cancelled() {
            run(&wake);
        }
        OnCancel { wake, at }
    }

    /// Sleeps for `time`, or until cancelled if that comes first. Whether it was.
    pub fn sleep(&self, time: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        let _woken = self.on_cancel(move || {
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(time);
        self.is_cancelled()
    }

    /// This one and those it follows.
    fn ancestry(&self) -> impl Iterator<Item = &Arc<Inner>> {
        std::iter::successors(Some(&self.inner), |inner| inner.parent.as_ref())
    }
}

impl Inner {
    fn wakes(&self) -> MutexGuard<'_, Wakes> {
        self.wakes.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn run(wake: &Wake) {
    let wake = wake.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(wake) = wake {
        wake();
    }
}

/// Until it's dropped, a cancel runs what [`Cancel::on_cancel`] was given. One
/// that has already begun may still finish while it's dropped.
#[must_use = "dropping it stops the wake"]
pub struct OnCancel {
    wake: Arc<Wake>,
    at: Vec<(Arc<Inner>, u64)>,
}

impl Drop for OnCancel {
    fn drop(&mut self) {
        self.wake.lock().unwrap_or_else(PoisonError::into_inner).take();
        for (inner, id) in &self.at {
            inner.wakes().list.retain(|(other, _)| other != id);
        }
    }
}

impl std::fmt::Debug for OnCancel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnCancel")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::Cancel;

    #[test]
    fn wakes_on_cancel() {
        let cancel = Cancel::new();
        let (tx, rx) = mpsc::channel();
        let _woken = cancel.on_cancel(move || tx.send("woken").unwrap());
        assert!(rx.try_recv().is_err());
        cancel.clone().cancel();
        assert_eq!(rx.try_recv(), Ok("woken"));
        // Only once.
        cancel.cancel();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn wakes_at_once_when_already_cancelled() {
        let cancel = Cancel::new();
        cancel.cancel();
        let (tx, rx) = mpsc::channel();
        let _woken = cancel.on_cancel(move || tx.send(()).unwrap());
        assert_eq!(rx.try_recv(), Ok(()));
    }

    #[test]
    fn dropped_guards_dont_wake() {
        let cancel = Cancel::new();
        let (tx, rx) = mpsc::channel();
        drop(cancel.on_cancel(move || tx.send(()).unwrap()));
        assert!(cancel.inner.wakes().list.is_empty());
        cancel.cancel();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn children_follow_their_parent() {
        let parent = Cancel::new();
        let child = parent.child();
        let (tx, rx) = mpsc::channel();
        let woken = child.on_cancel(move || tx.send(()).unwrap());
        assert!(!child.is_cancelled());
        parent.cancel();
        assert!(child.is_cancelled());
        assert_eq!(rx.try_recv(), Ok(()));
        drop(woken);
        // But not the other way round.
        let parent = Cancel::new();
        let child = parent.child();
        child.cancel();
        assert!(!parent.is_cancelled());
    }

    #[test]
    fn sleeps_until_cancelled() {
        let cancel = Cancel::new();
        assert!(!cancel.sleep(Duration::from_millis(1)));
        let start = Instant::now();
        let other = cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            other.cancel();
        });
        assert!(cancel.sleep(Duration::from_secs(60)));
        assert!(start.elapsed() < Duration::from_secs(30));
        canceller.join().unwrap();
    }
}
