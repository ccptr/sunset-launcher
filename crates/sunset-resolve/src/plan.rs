// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;

use sunset_types::*;

use crate::Catalog;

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
    /// Present when the game version changes, so worlds need a backup. `from`
    /// is absent for a new instance.
    pub game: Option<(Option<GameVersionId>, GameVersionId)>,
    pub mods: Vec<ModChange>,
    /// Files only the user can download.
    pub manual_downloads: Vec<NeededFile>,
    pub passed_over: Vec<Blocker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModChange {
    pub key: ModKey,
    pub group: Group,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Updated { from: VersionId, to: VersionId },
    Suspended(Reason),
    Restored,
    Shadowed(ShadowedBy),
    Disabled,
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
                Reason::Needs(dep) => write!(f, "{key} needs {dep}, which isn't available"),
                Reason::NeedsMod(id) => write!(f, "{key} needs a compatible version of {id}"),
                Reason::IncompatibleWith(other) => write!(f, "{key} can't run with {other}"),
                Reason::PackSuspended => write!(f, "{key} is in a suspended pack"),
            },
            Self::PackHasNoVersion(key) => write!(f, "the pack {key} has no matching version"),
            Self::PackHasNoLoader(key) => write!(f, "the pack {key} has no loader to run on"),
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
    if old.is_some_and(|old| old.same_as(&new)) {
        return Plan::UpToDate { passed_over };
    }
    let from = old.map(|l| l.game.version.clone());
    let game = (from.as_ref() != Some(&new.game.version)).then(|| (from, new.game.version.clone()));
    let mods = mod_changes(old.map_or(&[], |l| &l.mods), &new.mods);
    let manual = |kind, list: &[LockedContent]| -> Vec<NeededFile> {
        list.iter()
            .filter(|c| c.status == Status::Active && c.file.is_none())
            .filter_map(|c| {
                let id = c.version_id.as_ref()?;
                let v = catalog.mod_versions(&c.key).iter().find(|v| v.id == *id)?;
                let (key, version) = (c.key.clone(), id.clone());
                v.manual_download.then_some(NeededFile { kind, key, version, manual: true })
            })
            .collect()
    };
    // A mod's file is always read before it is locked; these aren't.
    let mut manual_downloads = manual(NeededKind::ResourcePack, &new.resource_packs);
    manual_downloads.extend(manual(NeededKind::ShaderPack, &new.shader_packs));
    Plan::Change(Box::new(Change { lock: new, game, mods, manual_downloads, passed_over }))
}

fn mod_changes(old: &[LockedMod], new: &[LockedMod]) -> Vec<ModChange> {
    let same = |a: &LockedMod, b: &LockedMod| a.key == b.key && a.group == b.group;
    let mut changes = Vec::new();
    let mut push = |m: &LockedMod, kind| {
        changes.push(ModChange { key: m.key.clone(), group: m.group, kind });
    };
    for m in new {
        let was = old.iter().find(|o| same(o, m));
        let was_status = was.map(|w| w.status);
        match m.status {
            Status::Active => match was {
                None => push(m, ChangeKind::Added),
                Some(w) if w.status != Status::Active => push(m, ChangeKind::Restored),
                Some(w) => {
                    if let (Some(from), Some(to)) = (&w.version_id, &m.version_id)
                        && from != to
                    {
                        push(m, ChangeKind::Updated { from: from.clone(), to: to.clone() });
                    }
                }
            },
            Status::Suspended if was_status != Some(Status::Suspended) => {
                if let Some(reason) = &m.reason {
                    push(m, ChangeKind::Suspended(reason.clone()));
                }
            }
            Status::Shadowed if was_status != Some(Status::Shadowed) => {
                if let Some(by) = &m.shadowed_by {
                    push(m, ChangeKind::Shadowed(by.clone()));
                }
            }
            Status::Disabled if was_status != Some(Status::Disabled) => {
                push(m, ChangeKind::Disabled);
            }
            Status::Suspended | Status::Shadowed | Status::Disabled => {}
        }
    }
    for o in old.iter().filter(|o| !new.iter().any(|m| same(o, m))) {
        push(o, ChangeKind::Removed);
    }
    changes
}
