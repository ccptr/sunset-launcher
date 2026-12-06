// SPDX-License-Identifier: GPL-2.0-or-later
//! Decides what an instance should run: `resolve(spec, lock, catalog) -> Plan`.
//! Pure; the rules are in PLAN.md and ARCHITECTURE.md, Resolving.

mod attempt;
mod catalog;
mod diff;
mod pick;
mod plan;
mod search;

pub use catalog::{Catalog, Snapshot};
pub use diff::{ChangeKind, ContentChange, Diff, ModChange};
pub use plan::{Blocker, Change, NeededFile, NeededKind, Plan, Warning, Why};

use sunset_types::*;

use attempt::{Outcome, attempt};
use pick::PackChoice;

/// What to try: a game version, with the pack version to run on it.
struct Candidate<'a> {
    game: &'a GameVersion,
    pack: PackChoice<'a>,
}

/// Tries each candidate game version, newest first, and stops at the first
/// that isn't blocked.
pub fn resolve(spec: &Spec, lock: Option<&Lock>, catalog: &dyn Catalog) -> Plan {
    if lock.is_some_and(|l| l.game.held) {
        return Plan::UpToDate { passed_over: Vec::new() };
    }
    let candidates = match candidates(spec, lock, catalog) {
        Ok(candidates) => candidates,
        Err(why) => return Plan::Blocked(vec![Blocker { game: None, why }]),
    };
    let mut passed_over = Vec::new();
    for candidate in candidates {
        match attempt(spec, lock, catalog, &candidate) {
            Outcome::NeedsFiles(files) => return Plan::NeedsFiles(files),
            Outcome::Done(new) => return plan::finish(lock, *new, catalog, passed_over),
            Outcome::Blocked(whys) => passed_over.extend(
                whys.into_iter().map(|why| Blocker { game: Some(candidate.game.id.clone()), why }),
            ),
        }
    }
    Plan::Blocked(passed_over)
}

fn candidates<'a>(
    spec: &'a Spec,
    lock: Option<&'a Lock>,
    catalog: &'a dyn Catalog,
) -> Result<Vec<Candidate<'a>>, Why> {
    let games = catalog.game_versions();
    let index_of = |id: &GameVersionId| {
        games.iter().position(|g| g.id == *id).ok_or_else(|| Why::UnknownGameVersion(id.clone()))
    };
    let eligible = |g: &GameVersion| match spec.game.policy {
        GamePolicy::LatestRelease => g.kind == VersionKind::Release,
        GamePolicy::LatestSnapshot => {
            matches!(g.kind, VersionKind::Release | VersionKind::Snapshot)
                && (spec.game.april_fools || !g.april_fools)
        }
        GamePolicy::Exact | GamePolicy::FollowPack => false,
    };
    let current = lock.map(|l| index_of(&l.game.version)).transpose();
    let indices: Vec<usize> = match spec.game.policy {
        GamePolicy::Exact => {
            let id = spec.game.version.as_ref().ok_or(Why::NoExactVersion)?;
            vec![index_of(id)?]
        }
        GamePolicy::FollowPack => {
            let pack = spec.pack.as_ref().ok_or(Why::NoPackToFollow)?;
            return pick::follow_pack(spec, pack, lock, catalog, current?).map(|found| {
                found
                    .into_iter()
                    .map(|(game, version)| Candidate { game, pack: PackChoice::Version(version) })
                    .collect()
            });
        }
        GamePolicy::LatestRelease | GamePolicy::LatestSnapshot => {
            let current = current?;
            // The current version stays a candidate even if the policy no
            // longer covers it, so that nothing ever moves below it.
            let last = current.unwrap_or(games.len().saturating_sub(1));
            (0..games.len())
                .take_while(|&i| i <= last)
                .filter(|&i| eligible(&games[i]) || Some(i) == current)
                .collect()
        }
    };
    if indices.is_empty() {
        return Err(Why::NoGameVersions);
    }
    Ok(indices
        .into_iter()
        .map(|i| Candidate {
            game: &games[i],
            pack: pick::pack_for(spec, lock, catalog, &games[i]),
        })
        .collect())
}
