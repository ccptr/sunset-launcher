// SPDX-License-Identifier: GPL-2.0-or-later
//! Changing which Minecraft version an instance plays, or follows, in its
//! `instance.toml`. The next update installs what it says.

use sunset_instance::Claim;
use sunset_types::{GamePolicy, GameSpec, GameVersionId, VersionKind};

use crate::Launcher;
use crate::jobs::{EventKind, JobCtx, Step};

/// Which version an instance is to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameChoice {
    LatestRelease,
    /// The newest of snapshots, pre-releases, release candidates and releases.
    LatestSnapshot,
    /// Whichever its pack's version is for.
    FollowPack,
    /// This one, for good.
    Exact(GameVersionId),
}

/// What the game was, and is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameSet {
    pub old: GameSpec,
    pub new: GameSpec,
    /// The version installed, if it is.
    pub installed: Option<GameVersionId>,
    /// The version chosen is older than the one installed, which the worlds may
    /// have been opened in.
    pub older: bool,
    /// It follows snapshots, or is one.
    pub snapshot: bool,
    /// A rollback holds the instance, so no update installs this until it's
    /// resumed.
    pub held: bool,
}

impl GameSet {
    pub fn changed(&self) -> bool {
        self.old != self.new
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SetGameError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    /// Mojang couldn't be asked whether the version exists.
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("Minecraft has no version {0}")]
    NoVersion(GameVersionId),
    #[error("the instance has no modpack to follow")]
    NoPack,
}

pub(crate) fn set_game(
    launcher: &Launcher,
    claim: &Claim,
    choice: GameChoice,
    ctx: &JobCtx,
) -> Result<GameSet, SetGameError> {
    let spec = claim.spec()?;
    let lock = claim.lock()?;
    let installed = lock.as_ref().map(|l| l.game.version.clone());
    let (policy, version) = match choice {
        GameChoice::LatestRelease => (GamePolicy::LatestRelease, None),
        GameChoice::LatestSnapshot => (GamePolicy::LatestSnapshot, None),
        GameChoice::FollowPack if spec.pack.is_none() => return Err(SetGameError::NoPack),
        GameChoice::FollowPack => (GamePolicy::FollowPack, None),
        GameChoice::Exact(version) => (GamePolicy::Exact, Some(version)),
    };
    let (mut older, mut snapshot) = (false, policy == GamePolicy::LatestSnapshot);
    if let Some(version) = &version {
        ctx.send(EventKind::Step(Step::Fetching));
        // Newest first.
        let versions = launcher.sources().game_versions()?;
        let at = |id: &GameVersionId| versions.iter().position(|g| g.id == *id);
        let Some(new) = at(version) else {
            return Err(SetGameError::NoVersion(version.clone()));
        };
        older = installed.as_ref().and_then(at).is_some_and(|installed| new > installed);
        snapshot = versions[new].kind == VersionKind::Snapshot;
    }
    let mut old = None;
    let spec = claim.edit(|spec| {
        old = Some(spec.game.clone());
        spec.game.policy = policy;
        spec.game.version = version;
    })?;
    let old = old.expect("edited");
    let held = lock.is_some_and(|l| l.game.held);
    Ok(GameSet { old, new: spec.game, installed, older, snapshot, held })
}
