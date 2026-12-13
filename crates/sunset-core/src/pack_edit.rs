// SPDX-License-Identifier: GPL-2.0-or-later
//! Choosing a pack's optional files again, and taking the pack away, in
//! `instance.toml`. The next update installs what it says.

use sunset_instance::Claim;
use sunset_net::Event as NetEvent;
use sunset_store::Health;
use sunset_types::{GamePolicy, GameVersionId, ModKey};

use crate::catalog::Fetch;
use crate::jobs::{EventKind, JobCtx, Step};
use crate::{Launcher, Question, pack};

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("the instance has no pack")]
    NoPack,
    #[error("the pack isn't installed yet: its first update asks about its optional files")]
    NotInstalled,
    #[error("its platform no longer has the installed version of the pack")]
    Gone,
    #[error("the installed version of the pack can't be read: {0}")]
    Unreadable(String),
    #[error("{0} can't be downloaded")]
    Download(String),
    #[error("it was cancelled")]
    Cancelled,
}

/// What choosing a pack's optional files again came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chosen {
    /// How many are now on, of how many, and whether that changed anything.
    Done { on: usize, of: usize, changed: bool },
    /// The installed version has none.
    NoneOptional,
    /// Nothing changed, as the question went unanswered.
    Unanswered,
}

/// Asks about all of the installed pack version's optional files, those turned
/// off unticked. Writes what is turned off to `[pack] disabled`, and what is
/// turned back on to `[pack] enabled`, so that updates don't ask about it.
pub(crate) fn choose_optional(
    launcher: &Launcher,
    claim: &Claim,
    ctx: &JobCtx,
) -> Result<Chosen, PackError> {
    let spec = claim.spec()?;
    let pack = spec.pack.as_ref().ok_or(PackError::NoPack)?;
    let lock = claim.lock()?;
    let locked = lock.as_ref().and_then(|l| l.pack.as_ref()).filter(|l| l.key == pack.key);
    let locked = locked.ok_or(PackError::NotInstalled)?;

    ctx.send(EventKind::Step(Step::Fetching));
    let sources = launcher.sources();
    let ids = std::slice::from_ref(&locked.version_id);
    let remote = sources.pack_versions_by_id(ids)?.into_iter().find(|r| r.key == pack.key);
    let remote = remote.ok_or(PackError::Gone)?;
    let store = launcher.store();
    let hash = remote.file.sha512().ok_or(PackError::Gone)?;
    if sunset_pack::read_before(store, &hash, spec.game.side).is_none()
        && store.check(&hash)? != Health::Good
    {
        let fetch = Fetch::from(remote.file);
        ctx.send(EventKind::Step(Step::Downloading));
        let mut on_event = |_: NetEvent| {};
        let download = [fetch.download(store.path(&hash))];
        sources.download(&download, ctx.cancel(), &mut on_event).map_err(|e| match e.index {
            Some(_) => PackError::Download(fetch.name.clone()),
            None => PackError::Cancelled,
        })?;
    }
    let read = match sunset_pack::read_stored(store, &hash, spec.game.side) {
        Ok(read) => read,
        Err(sunset_pack::Error::Store(e)) => return Err(e.into()),
        Err(e) => return Err(PackError::Unreadable(e.to_string())),
    };
    let jars: Vec<_> = read.mods.iter().map(|m| m.hash).collect();
    let found = sources.versions_by_hash(&jars)?;
    let mut files = pack::read(store, read, found).notes.optional;
    if files.is_empty() {
        return Ok(Chosen::NoneOptional);
    }
    for file in &mut files {
        file.on = !pack.disabled.contains(&file.id);
    }

    let asked: Vec<String> = files.iter().map(|f| f.id.clone()).collect();
    let was: Vec<bool> = files.iter().map(|f| f.on).collect();
    let of = files.len();
    let Some(off) = ctx.ask(files, Question::Optional) else {
        return match ctx.cancel().is_cancelled() {
            true => Err(PackError::Cancelled),
            false => Ok(Chosen::Unanswered),
        };
    };
    let changed = asked.iter().zip(&was).any(|(id, &on)| on == off.contains(id));
    if changed {
        claim.edit(|spec| {
            if let Some(pack) = &mut spec.pack {
                pack.disabled.retain(|d| !asked.contains(d));
                pack.disabled.extend(off.iter().filter(|o| asked.contains(o)).cloned());
                // Not installed, so not in the lock: an update would ask again.
                let back_on = asked.iter().zip(&was).filter(|(id, on)| !**on && !off.contains(id));
                let back_on: Vec<String> = back_on.map(|(id, _)| id.clone()).collect();
                pack.enabled.retain(|e| !off.contains(e) && !back_on.contains(e));
                pack.enabled.extend(back_on);
            }
        })?;
    }
    let on = asked.iter().filter(|id| !off.contains(id)).count();
    Ok(Chosen::Done { on, of, changed })
}

/// What taking the pack away did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub key: ModKey,
    /// The game version followed the pack, and now stays on this one; `None` if
    /// none was installed, and it follows the latest release instead.
    pub pinned: Option<Option<GameVersionId>>,
}

/// Takes the pack out of `instance.toml`. A game version that followed it
/// stays on the installed one. `None` if there was no pack.
pub(crate) fn remove(claim: &Claim) -> Result<Option<Removed>, PackError> {
    if claim.spec()?.pack.is_none() {
        return Ok(None);
    }
    let lock = claim.lock()?;
    let installed = lock.map(|l| l.game.version);
    let mut removed = None;
    claim.edit(|spec| {
        let Some(pack) = spec.pack.take() else { return };
        let mut pinned = None;
        if spec.game.policy == GamePolicy::FollowPack {
            spec.game.policy = match &installed {
                Some(_) => GamePolicy::Exact,
                None => GamePolicy::LatestRelease,
            };
            spec.game.version.clone_from(&installed);
            pinned = Some(installed.clone());
        }
        removed = Some(Removed { key: pack.key, pinned });
    })?;
    Ok(removed)
}
