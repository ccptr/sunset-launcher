// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;

use sunset_types::*;

use crate::{Catalog, Diff, pick};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    UpToDate {
        /// Why newer game versions weren't taken.
        passed_over: Vec<Blocker>,
    },
    Change(Box<Change>),
    /// Download and read these, then resolve again: platform metadata alone
    /// isn't enough to decide.
    NeedsFiles(Vec<NeededFile>),
    Blocked(Vec<Blocker>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub lock: Lock,
    /// How it differs from what is installed.
    pub diff: Diff,
    pub passed_over: Vec<Blocker>,
    /// What may go wrong, though nothing stopped the plan.
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The loader version the pack names and the one picked can't be
    /// compared, so the one picked may be too old for the pack.
    LoaderUnclear { pack: ModKey, named: PackLoader, running: String },
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoaderUnclear { pack, named, running } => write!(
                f,
                "the pack {pack} names {} {}, and it can't be told whether {running} is as \
                 new; if the game doesn't start, a newer loader may help",
                loader_name(named.kind),
                named.version,
            ),
        }
    }
}

fn loader_name(kind: Loader) -> &'static str {
    match kind {
        Loader::Fabric => "Fabric Loader",
        Loader::NeoForge => "NeoForge",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeededKind {
    Mod,
    Pack,
    ResourcePack,
    ShaderPack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeededFile {
    pub kind: NeededKind,
    pub key: ModKey,
    pub version: VersionId,
    /// The user has to download it in a browser.
    pub manual: bool,
}

/// Something keeping the instance from a game version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocker {
    /// The game version it blocks; absent when it blocks all of them.
    pub game: Option<GameVersionId>,
    pub why: Why,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// A mod that isn't droppable would be suspended.
    Mod {
        key: ModKey,
        reason: Reason,
    },
    /// The pack isn't droppable and has no version for this game version.
    PackHasNoVersion(ModKey),
    /// The pack isn't droppable and its loader doesn't support the version.
    PackHasNoLoader(ModKey),
    /// The pack isn't droppable and the loader version is older than the one
    /// it names, which is the oldest it runs on.
    PackNeedsLoader {
        key: ModKey,
        loader: PackLoader,
    },
    /// The pack's policy is a range, but its version numbers can't be read.
    PackNotNumbered(ModKey),
    UnknownGameVersion(GameVersionId),
    NoGameVersions,
    NoExactVersion,
    NoPackToFollow,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mod { key, reason } => match reason {
                Reason::NoVersionFor(game) => write!(f, "{key} has no version for {game}"),
                Reason::NoLoaderFor(game) => write!(f, "{key} has no loader for {game}"),
                Reason::NoLoader => write!(f, "{key} needs a loader, and the instance has none"),
                Reason::Needs(dep) => write!(f, "{key} needs {dep}, which isn't available"),
                Reason::NeedsMod(id) => write!(f, "{key} needs a compatible version of {id}"),
                Reason::IncompatibleWith(other) => write!(f, "{key} can't run with {other}"),
                Reason::PackSuspended => write!(f, "{key} is in a suspended pack"),
            },
            Self::PackHasNoVersion(key) => write!(f, "the pack {key} has no matching version"),
            Self::PackHasNoLoader(key) => write!(f, "the pack {key} has no loader to run on"),
            Self::PackNeedsLoader { key, loader } => {
                let name = loader_name(loader.kind);
                write!(f, "the pack {key} needs {name} {} or newer", loader.version)
            }
            Self::PackNotNumbered(key) => {
                write!(f, "the pack {key} isn't numbered, so it can't follow a range")
            }
            Self::UnknownGameVersion(id) => write!(f, "there is no Minecraft version {id}"),
            Self::NoGameVersions => f.write_str("no Minecraft version matches the policy"),
            Self::NoExactVersion => f.write_str("no Minecraft version is chosen"),
            Self::NoPackToFollow => f.write_str("there is no pack to follow"),
        }
    }
}

/// Compares the new lock with the old one.
pub(crate) fn finish(
    old: Option<&Lock>,
    new: Lock,
    catalog: &dyn Catalog,
    passed_over: Vec<Blocker>,
) -> Plan {
    // A mod's file is always read before it is locked. A resource or shader
    // pack's is only needed for its hash, which CurseForge doesn't give.
    let unknown = |kind, list: &[LockedContent]| -> Vec<NeededFile> {
        list.iter()
            .filter(|c| c.status == Status::Active && c.file.is_none())
            .filter_map(|c| {
                let id = c.version_id.as_ref()?;
                let v = catalog.mod_versions(&c.key).iter().find(|v| v.id == *id)?;
                let (key, version, manual) = (c.key.clone(), id.clone(), v.manual_download);
                Some(NeededFile { kind, key, version, manual })
            })
            .collect()
    };
    let mut needed = unknown(NeededKind::ResourcePack, &new.resource_packs);
    needed.extend(unknown(NeededKind::ShaderPack, &new.shader_packs));
    if !needed.is_empty() {
        return Plan::NeedsFiles(needed);
    }
    if old.is_some_and(|old| old.same_as(&new)) {
        return Plan::UpToDate { passed_over };
    }
    let diff = Diff::new(old, &new);
    let warnings = warnings(&new, catalog);
    Plan::Change(Box::new(Change { lock: new, diff, passed_over, warnings }))
}

fn warnings(new: &Lock, catalog: &dyn Catalog) -> Vec<Warning> {
    let (Some(pack), Some(loader)) = (&new.pack, &new.loader) else { return Vec::new() };
    let version = catalog.pack_versions(&pack.key).iter().find(|v| v.id == pack.version_id);
    let named = version.and_then(pick::named_loader).filter(|n| n.kind == loader.kind);
    let Some(named) = named.filter(|_| pack.status == PackStatus::Active) else {
        return Vec::new();
    };
    let all = catalog.loader_versions(loader.kind, &new.game.version);
    match pick::compare(all, &loader.version, &named.version) {
        Some(_) => Vec::new(),
        None => vec![Warning::LoaderUnclear {
            pack: pack.key.clone(),
            named: named.clone(),
            running: loader.version.clone(),
        }],
    }
}
