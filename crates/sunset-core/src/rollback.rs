// SPDX-License-Identifier: GPL-2.0-or-later
//! Going back to what was installed before the last update (ARCHITECTURE.md,
//! Rollback).

use std::sync::Arc;

use sunset_instance::{Claim, NotBackedUp};
use sunset_resolve::{Change, Diff};

use crate::Launcher;
use crate::jobs::{EventKind, JobCtx, Step};
use crate::update::{self, Changed, Outcome, UpdateError};

#[derive(Debug)]
pub enum RolledBack {
    /// What changed, and the backups made first.
    Done(Box<Changed>),
    /// Nothing changed: the game version would have, and the user didn't skip
    /// these worlds' backups.
    NotBackedUp(Arc<Vec<NotBackedUp>>),
    /// Nothing changed, as a question went unanswered.
    Unanswered,
}

/// Like an update to the lock before, worlds are backed up first if the game
/// version changes.
pub(crate) fn rollback(
    launcher: &Launcher,
    claim: &Claim,
    ctx: &JobCtx,
) -> Result<RolledBack, UpdateError> {
    let now = claim.lock()?;
    let nothing = || sunset_instance::Error::NothingToRollBackTo(claim.id().clone());
    let before = claim.previous()?.ok_or_else(nothing)?;
    let mut backups = Vec::new();
    if now.as_ref().map(|lock| &lock.game.version) != Some(&before.game.version) {
        match update::back_up(claim, ctx)? {
            Ok(made) => backups = made,
            Err(Outcome::NotBackedUp(not)) => return Ok(RolledBack::NotBackedUp(not)),
            Err(_) => return Ok(RolledBack::Unanswered),
        }
    }
    if ctx.cancel().is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    ctx.send(EventKind::Step(Step::Committing));
    let (lock, kept) = claim.rollback(launcher.store())?;
    let mut all = claim.recovered().to_vec();
    all.extend(kept);
    let pruned = update::prune(launcher, claim, &backups)?;
    let diff = Diff::new(now.as_ref(), &lock);
    let change = Change {
        lock,
        diff,
        manual_downloads: Vec::new(),
        passed_over: Vec::new(),
        warnings: Vec::new(),
    };
    let unplaced = update::place(launcher, claim, &claim.spec()?, &change.lock, ctx);
    let (turned_off, left_out) = (Vec::new(), Vec::new());
    let changed = Changed { change, turned_off, left_out, backups, kept: all, pruned, unplaced };
    Ok(RolledBack::Done(Box::new(changed)))
}
