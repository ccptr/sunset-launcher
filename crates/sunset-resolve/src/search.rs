// SPDX-License-Identifier: GPL-2.0-or-later
//! Version conflicts between mods: a jar's `depends` range that isn't met, or
//! a `breaks` range that is. Fabric Loader refuses to start on either.
//!
//! Other versions are tried first, fewest steps away from the preferred ones.
//! Only when none fit is a mod suspended.

use std::collections::{BTreeMap, BTreeSet};

use sunset_types::*;

use crate::attempt::{Attempt, Entry, Forced, Id, Origin, Ranks};
use crate::{NeededFile, Why};

/// How many combinations one search looks at before it gives up.
const LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `by` depends on a version of `with` that isn't the one there.
    Range,
    /// `by` refuses to run with this version of `with`.
    Breaks,
}

struct Conflict<'a> {
    kind: Kind,
    by: usize,
    with: usize,
    /// What `by` says about the mod id `with` provides.
    dep: &'a JarDep,
}

enum Found<'a> {
    Solution(Attempt<'a>),
    NeedsFiles(Vec<NeededFile>),
    Nothing,
}

pub(crate) enum Solved<'a> {
    Done(Attempt<'a>),
    NeedsFiles(Vec<NeededFile>),
    Blocked(Vec<Why>),
}

/// Settles every conflict in `root`, whose jars have all been read.
pub(crate) fn solve<'a>(root: &Attempt<'a>) -> Solved<'a> {
    let mut forced = Forced::new();
    loop {
        match search(root, &forced, Ranks::new(), None) {
            Found::Solution(attempt) => {
                let blockers = attempt.blockers();
                return match blockers.is_empty() {
                    true => Solved::Done(attempt),
                    false => Solved::Blocked(blockers),
                };
            }
            Found::NeedsFiles(files) => return Solved::NeedsFiles(files),
            Found::Nothing => {}
        }
        match one_by_one(root, &forced) {
            Found::Solution(attempt) => return Solved::Done(attempt),
            Found::NeedsFiles(files) => return Solved::NeedsFiles(files),
            Found::Nothing => {}
        }
        // One of the conflicts has to cost a mod: the first that can't be
        // solved even by itself.
        let mut attempt = root.rebuild(Ranks::new(), forced.clone());
        attempt.suspend_missing();
        let conflicts = conflicts(&attempt);
        let mut chosen = None;
        for conflict in &conflicts {
            let pair = pair(&attempt, conflict);
            match search(root, &forced, Ranks::new(), Some(&pair)) {
                Found::Solution(_) => {}
                Found::NeedsFiles(files) => return Solved::NeedsFiles(files),
                Found::Nothing => {
                    chosen = Some(conflict);
                    break;
                }
            }
        }
        let Some(conflict) = chosen.or(conflicts.first()) else {
            return Solved::Blocked(attempt.blockers());
        };
        match give_up(root, &attempt, &forced, conflict) {
            Ok(next) => forced = next,
            Err(whys) => return Solved::Blocked(whys),
        }
    }
}

fn pair(attempt: &Attempt, conflict: &Conflict) -> BTreeSet<Id> {
    [conflict.by, conflict.with].map(|i| attempt.entries[i].id()).into()
}

fn conflicts<'a>(attempt: &Attempt<'a>) -> Vec<Conflict<'a>> {
    let mut found = Vec::new();
    for (by, e) in attempt.entries.iter().enumerate().filter(|(_, e)| e.active()) {
        let Some(jar) = e.jar() else { continue };
        let depends = jar.depends.iter().map(|dep| (Kind::Range, dep));
        let breaks = jar.breaks.iter().map(|dep| (Kind::Breaks, dep));
        for (kind, dep) in depends.chain(breaks) {
            let mut providers: Vec<usize> = (0..attempt.entries.len())
                .filter(|&i| attempt.entries[i].active() && attempt.entries[i].has_id(&dep.id))
                .collect();
            // Of several copies (bundled in different jars) the loader can
            // choose whichever works.
            let fits = |&i: &usize| attempt.entries[i].provides(dep) == (kind == Kind::Range);
            let itself = kind == Kind::Breaks && providers.contains(&by);
            if itself || providers.iter().any(fits) {
                continue;
            }
            // The mod of that name rather than one that bundles it.
            providers.sort_by_key(|&i| attempt.entries[i].jar().is_none_or(|j| j.id != dep.id));
            if let Some(&with) = providers.first() {
                found.push(Conflict { kind, by, with, dep });
            }
        }
    }
    found
}

/// Settles the conflicts one after the other. This may not find the fewest
/// steps, but conflicts that have nothing to do with each other don't multiply.
fn one_by_one<'a>(root: &Attempt<'a>, forced: &Forced) -> Found<'a> {
    let mut ranks = Ranks::new();
    for _ in 0..LIMIT {
        let mut attempt = root.rebuild(ranks.clone(), forced.clone());
        attempt.suspend_missing();
        let pair = match conflicts(&attempt).first() {
            None => break,
            Some(conflict) => pair(&attempt, conflict),
        };
        match search(root, forced, ranks, Some(&pair)) {
            Found::Solution(attempt) => ranks = attempt.ranks,
            other => return other,
        }
    }
    let mut attempt = root.rebuild(ranks, forced.clone());
    attempt.suspend_missing();
    match conflicts(&attempt).is_empty() && attempt.blockers().is_empty() {
        true => Found::Solution(attempt),
        false => Found::Nothing,
    }
}

/// Looks for versions without conflicts (or without any between `focus`) that
/// cost no more mods than the preferred versions do. Best first.
fn search<'a>(
    root: &Attempt<'a>,
    forced: &Forced,
    start: Ranks,
    focus: Option<&BTreeSet<Id>>,
) -> Found<'a> {
    let mut queue = BTreeMap::from([((0, 0), start.clone())]);
    let mut seen = BTreeSet::from([start.clone()]);
    let mut accepted_loss = None;
    for _ in 0..LIMIT {
        let Some(((steps, _), ranks)) = queue.pop_first() else { break };
        let mut attempt = root.rebuild(ranks, forced.clone());
        let unread = attempt.unread();
        if !unread.is_empty() {
            return Found::NeedsFiles(unread);
        }
        attempt.suspend_missing();
        let lost = attempt.lost();
        if !lost.is_subset(accepted_loss.get_or_insert_with(|| lost.clone())) {
            continue;
        }
        let conflict = conflicts(&attempt)
            .into_iter()
            .find(|c| focus.is_none_or(|focus| *focus == pair(&attempt, c)));
        let Some(conflict) = conflict else { return Found::Solution(attempt) };
        for ranks in moves(&attempt, &conflict) {
            if seen.insert(ranks.clone()) {
                queue.insert((steps + 1, seen.len()), ranks);
            }
        }
    }
    Found::Nothing
}

/// The ways one step can go towards resolving a conflict, preferred first.
/// Every solution is reachable: either `by` has to move, which goes one version
/// at a time, or it stays, and then `with` can skip what `by` doesn't accept.
fn moves(attempt: &Attempt, conflict: &Conflict) -> Vec<Ranks> {
    let (by, with) = (&attempt.entries[conflict.by], &attempt.entries[conflict.with]);
    let move_by = next(attempt, by, |_| true);
    let move_with = next(attempt, with, |v| could_fit(conflict, with, v));
    match conflict.kind {
        Kind::Range => [move_with, move_by],
        Kind::Breaks => [move_by, move_with],
    }
    .into_iter()
    .flatten()
    .collect()
}

fn next(attempt: &Attempt, e: &Entry, fits: impl Fn(&ModVersion) -> bool) -> Option<Ranks> {
    // A pack's versions are its own, and it picked exactly one.
    if e.origin == Origin::Pack {
        return None;
    }
    let candidates = attempt.candidates(e);
    let rank = attempt.ranks.get(&e.key).copied().unwrap_or(0);
    // Nobody is asked to fetch a file by hand just to try it out.
    let usable = |v: &ModVersion| v.jar != Jar::Unread || !v.manual_download;
    let next =
        (rank + 1..candidates.len()).find(|&i| usable(candidates[i]) && fits(candidates[i]))?;
    let mut ranks = attempt.ranks.clone();
    ranks.insert(e.key.clone(), next);
    Some(ranks)
}

/// Whether `by` could accept this version of `with`. An unread one that is
/// older is taken to have a lower version.
fn could_fit(conflict: &Conflict, with: &Entry, v: &ModVersion) -> bool {
    let (dep, range) = (conflict.dep, conflict.kind == Kind::Range);
    match &v.jar {
        Jar::Read(jar) => {
            let has_id = jar.provided(with.side).any(|(id, _)| id == dep.id);
            match range {
                true => jar.satisfies(dep, with.side),
                false => !has_id || !jar.satisfies(dep, with.side),
            }
        }
        Jar::NoMetadata => !range,
        Jar::Unread => {
            let older = with.version.is_some_and(|now| v.published < now.published);
            let now = with.jar().and_then(|j| j.provided(with.side).find(|(id, _)| *id == dep.id));
            match (older, now) {
                (true, Some((_, now))) if range => dep.versions.older_could_match(now),
                (true, Some((_, now))) => !dep.versions.older_all_match(now),
                _ => true,
            }
        }
    }
}

/// Suspends one side of a conflict no versions solve.
fn give_up<'a>(
    root: &Attempt<'a>,
    attempt: &Attempt<'a>,
    forced: &Forced,
    conflict: &Conflict,
) -> Result<Forced, Vec<Why>> {
    let (by, with) = (&attempt.entries[conflict.by], &attempt.entries[conflict.with]);
    let without = |e: &Entry, reason: Reason| {
        let mut forced = forced.clone();
        forced.insert(e.id(), reason);
        let mut trial = root.rebuild(Ranks::new(), forced.clone());
        trial.suspend_missing();
        let active = trial.entries.iter().filter(|e| e.active()).count();
        let blockers = trial.blockers();
        (active, forced, blockers)
    };
    if conflict.kind == Kind::Range {
        // Without `with` there would be nothing for `by` to depend on either.
        let (_, forced, blockers) = without(by, Reason::NeedsMod(conflict.dep.id.clone()));
        return if blockers.is_empty() { Ok(forced) } else { Err(blockers) };
    }
    let incompatible = |other: &Entry| Reason::IncompatibleWith(other.key.clone());
    let (with_by, no_with, no_with_blockers) = without(with, incompatible(by));
    let (with_with, no_by, no_by_blockers) = without(by, incompatible(with));
    match (no_with_blockers.is_empty(), no_by_blockers.is_empty()) {
        // The one that takes fewer down with it; if equal, the one named.
        (true, true) if with_with > with_by => Ok(no_by),
        (true, _) => Ok(no_with),
        (false, true) => Ok(no_by),
        (false, false) => Err(vec![
            Why::Mod { key: by.key.clone(), reason: incompatible(with) },
            Why::Mod { key: with.key.clone(), reason: incompatible(by) },
        ]),
    }
}
