// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::{File, OpenOptions, TryLockError};
use std::ops::Deref;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sunset_types::{FORMAT, Lock, Spec};

use crate::{Error, Instance, edit, file};

/// A commit, written down whole before any of it is carried out. The moment it
/// has its name, the commit has happened.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Journal {
    format: u32,
    pub lock: Lock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<Lock>,
}

/// An instance that only this can change, until it's dropped.
#[derive(Debug)]
pub struct Claim {
    instance: Instance,
    /// The operating system lets go of it even if the launcher crashes.
    _busy: File,
}

impl Deref for Claim {
    type Target = Instance;

    fn deref(&self) -> &Instance {
        &self.instance
    }
}

impl Claim {
    pub(crate) fn new(instance: Instance) -> Result<Self, Error> {
        if instance.is_gone() {
            return Err(Error::Missing(instance.id));
        }
        let path = instance.busy_path();
        // Left where it is afterwards: deleting it could let two launchers
        // each lock a different one.
        let busy = OpenOptions::new().create(true).append(true).open(&path);
        let busy = busy.map_err(file::error(&path))?;
        match busy.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::Busy(instance.id)),
            Err(TryLockError::Error(e)) => return Err(file::error(&path)(e)),
        }
        file::clean(&instance.folder);
        let claim = Self { instance, _busy: busy };
        claim.carry_out()?;
        Ok(claim)
    }

    /// Changes `instance.toml`, leaving everything else the user wrote in it as
    /// it is.
    pub fn edit(&self, change: impl FnOnce(&mut Spec)) -> Result<Spec, Error> {
        let path = self.spec_path();
        let text = file::read(&path)?.ok_or_else(|| Error::Missing(self.id.clone()))?;
        let old: Spec = file::parse(&path, &text)?;
        let mut new = old.clone();
        change(&mut new);
        if new != old {
            file::write(&path, &edit::edit(&text, &old, &new)?)?;
        }
        Ok(new)
    }

    /// Makes `lock` what is installed. If this fails before the commit has
    /// happened, the instance is as it was; after, the next claim or commit
    /// finishes it.
    pub fn commit(&self, lock: Lock) -> Result<(), Error> {
        self.carry_out()?;
        let prev = self.lock()?;
        self.write(Lock { resolved_at: Some(Timestamp::now()), ..lock }, prev)
    }

    /// Goes back to what was installed before, and holds the instance there.
    pub fn rollback(&self) -> Result<Lock, Error> {
        self.carry_out()?;
        let nothing = || Error::NothingToRollBackTo(self.id.clone());
        let mut lock = self.previous()?.ok_or_else(nothing)?;
        lock.game.held = true;
        self.write(lock.clone(), self.lock()?)?;
        Ok(lock)
    }

    /// Lets updates go on after a rollback. Whether it was held.
    pub fn resume(&self) -> Result<bool, Error> {
        self.carry_out()?;
        let Some(mut lock) = self.lock()?.filter(|l| l.game.held) else { return Ok(false) };
        lock.game.held = false;
        file::write(&self.lock_path(), &toml::to_string(&lock)?)?;
        Ok(true)
    }

    fn write(&self, lock: Lock, prev: Option<Lock>) -> Result<(), Error> {
        let journal = Journal { format: FORMAT, lock, prev };
        file::write(&self.journal_path(), &toml::to_string(&journal)?)?;
        self.carry_out()
    }

    /// Does what the journal says, if there is one. It may have been done
    /// partly, or completely, before.
    fn carry_out(&self) -> Result<(), Error> {
        let Some(journal) = self.journal()? else { return Ok(()) };
        match &journal.prev {
            Some(prev) => file::write(&self.prev_path(), &toml::to_string(prev)?)?,
            None => file::remove(&self.prev_path())?,
        }
        file::write(&self.lock_path(), &toml::to_string(&journal.lock)?)?;
        file::remove(&self.journal_path())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use sunset_types::{GamePolicy, GameSpec, LockedGame};

    use super::*;
    use crate::Instances;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn instance(name: &str) -> (Dir, Instance) {
        let dir = Dir(std::env::temp_dir().join(format!("sunset-{name}-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        let policy = GamePolicy::LatestRelease;
        let spec = Spec {
            name: "Test".into(),
            game: GameSpec { runtime: "java".into(), policy, version: None, april_fools: false },
            loader: None,
            pack: None,
            mods: Vec::new(),
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
            updates: Default::default(),
            backups: Default::default(),
        };
        let instance = Instances::open(&dir.0).unwrap().create(&spec).unwrap();
        (dir, instance)
    }

    fn lock(version: &str) -> Lock {
        Lock::new(LockedGame { version: version.into(), data_version: None, held: false })
    }

    /// The versions installed and to roll back to, and whether it's held.
    fn state(i: &Instance) -> (Option<String>, Option<String>, bool) {
        let version = |l: &Lock| l.game.version.to_string();
        let lock = i.lock().unwrap();
        let held = lock.as_ref().is_some_and(|l| l.game.held);
        (lock.as_ref().map(version), i.previous().unwrap().as_ref().map(version), held)
    }

    /// Stops `change` after each of its steps in turn, and checks that the
    /// instance is fully old or fully new, both before and after the next
    /// launcher claims it.
    fn crash(
        name: &str,
        before: impl Fn(&Claim) -> Result<(), Error>,
        change: impl Fn(&Claim) -> Result<(), Error>,
    ) {
        let mut outcomes = Vec::new();
        for steps in 1.. {
            let (_dir, i) = instance(name);
            let claim = i.claim().unwrap();
            before(&claim).unwrap();
            let old = state(&i);
            let (result, finished) = file::after(steps, || change(&claim));
            assert_eq!(result.is_ok(), finished, "{result:?}");
            let crashed = state(&i);
            drop(claim);
            i.claim().unwrap();
            assert_eq!(state(&i), crashed, "after {steps} steps");
            assert!(!i.journal_path().exists());
            let parts = fs::read_dir(i.folder())
                .unwrap()
                .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part"));
            assert_eq!(parts.count(), 0);
            outcomes.push((crashed, old));
            if finished {
                break;
            }
        }
        let new = outcomes.last().unwrap().0.clone();
        let mut happened = false;
        for (state, old) in outcomes {
            happened |= state == new && state != old;
            assert_eq!(state, if happened { new.clone() } else { old });
        }
        assert!(happened);
    }

    fn commit(versions: &[&str]) -> impl Fn(&Claim) -> Result<(), Error> {
        move |claim| versions.iter().try_for_each(|v| claim.commit(lock(v)))
    }

    #[test]
    fn a_crash_leaves_a_commit_fully_old_or_fully_new() {
        crash("first", commit(&[]), commit(&["26.1"]));
        crash("second", commit(&["26.1"]), commit(&["26.2"]));
        crash("third", commit(&["26.1", "26.2"]), commit(&["26.3"]));
    }

    #[test]
    fn a_crash_leaves_a_rollback_fully_old_or_fully_new() {
        crash("rollback", commit(&["26.1", "26.2"]), |c| c.rollback().map(drop));
    }

    #[test]
    fn a_crash_leaves_resuming_fully_old_or_fully_new() {
        let rolled_back = |c: &Claim| {
            commit(&["26.1", "26.2"])(c)?;
            c.rollback().map(drop)
        };
        crash("resume", rolled_back, |c| c.resume().map(drop));
    }

    #[test]
    fn crashing_again_while_recovering_is_fine() {
        for first in 1.. {
            let (_dir, i) = instance("again");
            let claim = i.claim().unwrap();
            claim.commit(lock("26.1")).unwrap();
            claim.commit(lock("26.2")).unwrap();
            let (_, finished) = file::after(first, || claim.commit(lock("26.3")));
            drop(claim);
            let crashed = state(&i);
            for second in 1.. {
                let (claim, finished) = file::after(second, || i.claim());
                drop(claim);
                assert_eq!(state(&i), crashed, "after {first}, then {second}");
                if finished {
                    break;
                }
            }
            if finished {
                break;
            }
        }
    }

    /// The same launcher carries on after an error, such as a full disk.
    #[test]
    fn a_failed_commit_is_finished_by_the_next() {
        for steps in 1.. {
            let (_dir, i) = instance("next");
            let claim = i.claim().unwrap();
            claim.commit(lock("26.1")).unwrap();
            let (_, finished) = file::after(steps, || claim.commit(lock("26.2")));
            let (installed, _, _) = state(&i);
            claim.commit(lock("26.3")).unwrap();
            assert_eq!(state(&i), (Some("26.3".into()), installed, false));
            if finished {
                break;
            }
        }
    }
}
