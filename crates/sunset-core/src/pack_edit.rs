// SPDX-License-Identifier: GPL-2.0-or-later
//! Choosing a pack's optional files again, and taking the pack away, in
//! `instance.toml`. The next update installs what it says.

use sunset_instance::Claim;
use sunset_net::{Checksum, Event as NetEvent};
use sunset_store::Health;
use sunset_types::{GamePolicy, GameVersionId, ModKey, Spec};

use crate::catalog::{Fetch, Known};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::{Launcher, Question, UpdateError, pack, update};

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
    /// Getting the pack's file, which only a person may be able to download.
    #[error(transparent)]
    Update(Box<UpdateError>),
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
    let ids = [(pack.key.clone(), locked.version_id.clone())];
    let remote = sources.pack_versions_by_id(&ids)?.into_iter().find(|r| r.key == pack.key);
    let remote = remote.ok_or(PackError::Gone)?;
    let store = launcher.store();
    let side = spec.game.side;
    let hash = match remote.file.checksum {
        Checksum::Sha512(hash) => Some(hash),
        Checksum::Sha1(sha1) => store.by_sha1(&sha1),
    };
    let hash = match hash {
        Some(hash) => {
            if sunset_pack::read_before(store, &hash, side).is_none()
                && store.check(&hash)? != Health::Good
            {
                let fetch = Fetch::from(remote.file);
                ctx.send(EventKind::Step(Step::Downloading));
                let mut on_event = |_: NetEvent| {};
                let download = [fetch.download(store.path(&hash))];
                let got = sources.download(&download, ctx.cancel(), &mut on_event);
                got.map_err(|e| match e.index {
                    Some(_) => PackError::Download(fetch.name.clone()),
                    None => PackError::Cancelled,
                })?;
            }
            hash
        }
        // CurseForge's, which is known by its SHA-512 once it's downloaded, or
        // picked up if only a person can download it.
        None => {
            let (key, id) = (&remote.key, &remote.version.id);
            let known = Known::unhashed_only(key, id, Fetch::from(remote.file.clone()));
            let got = update::download_with(launcher, &known, &[], &[(key, id)], ctx);
            got.map_err(|e| match e {
                UpdateError::Cancelled => PackError::Cancelled,
                e => PackError::Update(Box::new(e)),
            })?[0]
        }
    };
    let read = match sunset_pack::read_stored(store, &hash, side) {
        Ok(read) => read,
        Err(sunset_pack::Error::Store(e)) => return Err(e.into()),
        Err(e) => return Err(PackError::Unreadable(e.to_string())),
    };
    let read = pack::look_up(sources, store, side, read)?.map_err(PackError::Unreadable)?;
    let mut files = read.notes.optional;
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
    let installed = claim.lock()?.map(|l| l.game.version);
    let mut removed = None;
    claim.edit(|spec| removed = take(spec, installed.as_ref()))?;
    Ok(removed)
}

/// Takes the pack out of `spec`, where `installed` is the game version
/// installed. A game version that followed it stays on that one.
pub(crate) fn take(spec: &mut Spec, installed: Option<&GameVersionId>) -> Option<Removed> {
    let pack = spec.pack.take()?;
    let mut pinned = None;
    if spec.game.policy == GamePolicy::FollowPack {
        spec.game.policy = match installed {
            Some(_) => GamePolicy::Exact,
            None => GamePolicy::LatestRelease,
        };
        spec.game.version = installed.cloned();
        pinned = Some(installed.cloned());
    }
    Some(Removed { key: pack.key, pinned })
}
