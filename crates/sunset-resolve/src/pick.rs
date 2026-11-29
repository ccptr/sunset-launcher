// SPDX-License-Identifier: GPL-2.0-or-later
//! Choosing one version of something.

use std::cmp::Reverse;

use sunset_types::*;

use crate::{Catalog, Why};

/// The newest stable loader version, or the newest if none is stable.
pub(crate) fn loader<'a>(
    spec: &LoaderSpec,
    catalog: &'a dyn Catalog,
    game: &GameVersion,
) -> Option<&'a LoaderVersion> {
    let all = catalog.loader_versions(spec.kind, &game.id);
    match spec.policy {
        LoaderPolicy::Latest => all.iter().find(|l| l.stable).or(all.first()),
        LoaderPolicy::Exact => all.iter().find(|l| Some(&l.version) == spec.version.as_ref()),
    }
}

/// The versions of a mod that could run, best first: the most stable channel,
/// then the newest in it.
pub(crate) fn mod_versions<'a>(
    catalog: &'a dyn Catalog,
    key: &ModKey,
    policy: &VersionPolicy,
    pinned: Option<&VersionId>,
    game: &GameVersion,
    loader: (Loader, &LoaderVersion),
) -> Vec<&'a ModVersion> {
    ranked(catalog, key, policy, pinned, |v| fits(key, v, game, loader))
}

/// The version of a resource or shader pack to use. These have no loader.
pub(crate) fn content_version<'a>(
    catalog: &'a dyn Catalog,
    key: &ModKey,
    policy: &VersionPolicy,
    pinned: Option<&VersionId>,
    game: &GameVersion,
) -> Option<&'a ModVersion> {
    let local = key.source() == Source::Local;
    ranked(catalog, key, policy, pinned, |v| local || v.game_versions.contains(&game.id))
        .first()
        .copied()
}

fn ranked<'a>(
    catalog: &'a dyn Catalog,
    key: &ModKey,
    policy: &VersionPolicy,
    pinned: Option<&VersionId>,
    fits: impl Fn(&ModVersion) -> bool,
) -> Vec<&'a ModVersion> {
    let mut found: Vec<&ModVersion> = catalog
        .mod_versions(key)
        .iter()
        .filter(|v| fits(v) && allowed(policy, pinned, &v.id, || mod_number(v)))
        .collect();
    found.sort_by_key(|v| (v.channel, Reverse((v.published, &v.id))));
    found
}

fn allowed(
    policy: &VersionPolicy,
    pinned: Option<&VersionId>,
    id: &VersionId,
    number: impl FnOnce() -> Option<Number>,
) -> bool {
    match policy {
        VersionPolicy::Latest => true,
        // With nothing to pin yet, the newest is taken and pinned from then on.
        VersionPolicy::Exact => pinned.is_none_or(|pinned| pinned == id),
        VersionPolicy::Range(range) => number().is_some_and(|n| range.contains(&n)),
    }
}

/// The jar knows its own version best; platforms allow any string.
fn mod_number(v: &ModVersion) -> Option<Number> {
    let string = v.jar.meta().map_or(&v.number, |jar| &jar.version);
    Number::parse_lenient(string, &v.game_versions)
}

fn fits(
    key: &ModKey,
    v: &ModVersion,
    game: &GameVersion,
    (kind, loader): (Loader, &LoaderVersion),
) -> bool {
    let local = key.source() == Source::Local;
    let Some(jar) = v.jar.meta() else {
        // A local file has nothing but its jar metadata to go by.
        return !local && v.loaders.contains(&kind) && v.game_versions.contains(&game.id);
    };
    let matches = |dep: &JarDep| match dep.id.as_str() {
        "minecraft" => game.loader_visible_id().map(|id| dep.versions.matches(id)),
        "fabricloader" => Some(dep.versions.matches(&loader.version)),
        _ => None,
    };
    v.loaders.contains(&kind)
        && (local || v.game_versions.contains(&game.id))
        && jar.depends.iter().all(|dep| matches(dep) != Some(false))
        && jar.breaks.iter().all(|dep| matches(dep) != Some(true))
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum PackChoice<'a> {
    NoPack,
    Version(&'a PackVersion),
    /// There is a pack, but no version of it for this game version.
    Nothing,
    NotNumbered,
}

/// A pack's versions in order, by number if most have one and by date if not.
struct Ordered<'a> {
    versions: &'a [PackVersion],
    numbered: bool,
}

impl<'a> Ordered<'a> {
    fn new(versions: &'a [PackVersion]) -> Self {
        let unreadable = versions.iter().filter(|v| pack_number(v).is_none()).count();
        Self { versions, numbered: unreadable * 2 <= versions.len() }
    }

    /// Compares by number first, then by date.
    fn rank(&self, v: &'a PackVersion) -> impl Ord + use<'a> {
        let number = if self.numbered { pack_number(v) } else { None };
        (number, v.published, &v.id)
    }
}

fn pack_number(v: &PackVersion) -> Option<Number> {
    Number::parse_lenient(&v.number, &v.game_versions)
}

/// The pack's locked version, if the lock is about this pack.
pub(crate) fn locked_pack<'a>(pack: &PackSpec, lock: Option<&'a Lock>) -> Option<&'a LockedPack> {
    lock?.pack.as_ref().filter(|locked| locked.key == pack.key)
}

/// The pack's versions its policy allows, newest first. The locked version is
/// always allowed (unless another one is pinned), and nothing older than it
/// is. Only versions that `targets` accepts count.
fn pack_versions<'a>(
    spec: &Spec,
    pack: &PackSpec,
    lock: Option<&Lock>,
    catalog: &'a dyn Catalog,
    targets: impl Fn(&PackVersion) -> bool,
) -> Result<Vec<&'a PackVersion>, PackChoice<'a>> {
    let all = catalog.pack_versions(&pack.key);
    let ordered = Ordered::new(all);
    if matches!(pack.policy.pack, VersionPolicy::Range(_)) && !ordered.numbered {
        return Err(PackChoice::NotNumbered);
    }
    let kind = spec.loader.as_ref().map(|l| l.kind);
    let locked_id = locked_pack(pack, lock).map(|l| &l.version_id);
    let exact = pack.policy.pack == VersionPolicy::Exact;
    let pinned = pack.version.as_ref().filter(|_| exact).or(locked_id);
    let usable = |v: &&PackVersion| {
        (v.loaders.is_empty() || kind.is_some_and(|k| v.loaders.contains(&k))) && targets(v)
    };
    let locked =
        ordered.versions.iter().filter(|v| !exact && Some(&v.id) == locked_id).find(|v| usable(v));
    let mut found: Vec<&PackVersion> = ordered
        .versions
        .iter()
        .filter(usable)
        .filter(|v| exact && pinned.is_some() || v.channel <= pack.policy.channel)
        .filter(|v| allowed(&pack.policy.pack, pinned, &v.id, || pack_number(v)))
        .filter(|v| locked.is_none_or(|l| ordered.rank(v) > ordered.rank(l)))
        .chain(locked)
        .collect();
    found.sort_by_key(|v| Reverse(ordered.rank(v)));
    Ok(found)
}

/// The pack version for an instance that chooses its own game version. The
/// `mc` axis of the pack's policy doesn't apply.
pub(crate) fn pack_for<'a>(
    spec: &Spec,
    lock: Option<&Lock>,
    catalog: &'a dyn Catalog,
    game: &GameVersion,
) -> PackChoice<'a> {
    let Some(pack) = &spec.pack else { return PackChoice::NoPack };
    let targets = |v: &PackVersion| v.game_versions.contains(&game.id);
    match pack_versions(spec, pack, lock, catalog, targets) {
        Ok(found) => found.first().map_or(PackChoice::Nothing, |v| PackChoice::Version(v)),
        Err(choice) => choice,
    }
}

/// The pack versions a `follow-pack` instance can move to, newest first, each
/// with the game version it brings. `current` is the game version's index now.
pub(crate) fn follow_pack<'a>(
    spec: &Spec,
    pack: &PackSpec,
    lock: Option<&Lock>,
    catalog: &'a dyn Catalog,
    current: Option<usize>,
) -> Result<Vec<(&'a GameVersion, &'a PackVersion)>, Why> {
    let games = catalog.game_versions();
    let pre_releases = pack.policy.channel != Channel::Release;
    let permitted = |i: usize| {
        let in_axis = match &pack.policy.mc {
            GameAxis::Any => true,
            GameAxis::Same => current.is_none_or(|c| c == i),
            GameAxis::Range(range) => range.contains(games, i, pre_releases),
        };
        // Never below the current version, which itself always stays allowed.
        Some(i) == current || (in_axis && current.is_none_or(|c| i < c))
    };
    let newest_game = |v: &PackVersion| {
        (0..games.len()).find(|&i| permitted(i) && v.game_versions.contains(&games[i].id))
    };
    let targets = |v: &PackVersion| newest_game(v).is_some();
    let found = pack_versions(spec, pack, lock, catalog, targets)
        .map_err(|_| Why::PackNotNumbered(pack.key.clone()))?;
    if found.is_empty() {
        return Err(Why::PackHasNoVersion(pack.key.clone()));
    }
    Ok(found.into_iter().filter_map(|v| Some((&games[newest_game(v)?], v))).collect())
}
