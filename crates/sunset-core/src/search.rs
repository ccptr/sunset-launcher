// SPDX-License-Identifier: GPL-2.0-or-later
//! Searching the platforms for projects to add.

use std::path::PathBuf;

use sunset_instance::InstanceId;
use sunset_types::{GamePolicy, GameVersionId, Loader, Source};

use crate::jobs::{EventKind, JobCtx, Step};
use crate::{Found, Kind, Launcher, Search};

/// What to search for, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    pub query: String,
    /// [`Kind::Other`] looks for every kind.
    pub kind: Kind,
    /// The platforms to search, in the order to show them.
    pub on: Vec<Source>,
    /// Only what fits this instance: has a version for its game version, and
    /// for a mod or modpack, runs on its loader.
    pub fits: Option<InstanceId>,
    /// How many at most, from each platform.
    pub limit: u32,
}

/// What a search found.
#[derive(Debug)]
pub struct Searched {
    /// The game version and loader it was narrowed to, for an instance.
    pub game: Option<GameVersionId>,
    pub loader: Option<Loader>,
    /// Each platform's, in the order asked.
    pub found: Vec<(Source, Result<Found, SearchError>)>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error(
        "it needs an API key, and this build has none: give one as `api-key` under \
         `[curseforge]` in {}",
        .0.display()
    )]
    NoKey(PathBuf),
}

/// Searches each platform in turn. One that fails doesn't keep the others from
/// being searched.
pub(crate) fn search(
    launcher: &Launcher,
    options: &SearchOptions,
    ctx: &JobCtx,
) -> Result<Searched, sunset_instance::Error> {
    let (game, loader) = match &options.fits {
        Some(id) => fits(launcher, id)?,
        None => (None, None),
    };
    // Resource and shader packs don't run on a mod loader.
    let loader = loader.filter(|_| matches!(options.kind, Kind::Mod | Kind::Modpack));
    let search = Search {
        query: options.query.clone(),
        kind: options.kind,
        loader,
        game: game.clone(),
        limit: options.limit,
    };
    ctx.send(EventKind::Step(Step::Fetching));
    let mut found = Vec::new();
    for &on in &options.on {
        if ctx.cancel().is_cancelled() {
            break;
        }
        let result = match launcher.sources().search(on, &search) {
            Ok(Some(hits)) => Ok(hits),
            Ok(None) => Err(SearchError::NoKey(launcher.dirs().settings())),
            Err(e) => Err(SearchError::Net(e)),
        };
        found.push((on, result));
    }
    Ok(Searched { game, loader, found })
}

/// The game version an instance has installed, or else the one it stays on,
/// and the loader it runs, or else the one it's to have.
fn fits(
    launcher: &Launcher,
    id: &InstanceId,
) -> Result<(Option<GameVersionId>, Option<Loader>), sunset_instance::Error> {
    let instance = launcher.instances().get(id)?;
    let (spec, lock) = (instance.spec()?, instance.lock()?);
    let game = match (&lock, spec.game.policy) {
        (Some(lock), _) => Some(lock.game.version.clone()),
        (None, GamePolicy::Exact) => spec.game.version.clone(),
        (None, _) => None,
    };
    let loader = spec.loader.map(|l| l.kind);
    Ok((game, loader))
}
