// SPDX-License-Identifier: GPL-2.0-or-later
//! Results, in words.

use std::fmt::Write;

use sunset_core::{Changed, Outcome, Updated};
use sunset_resolve::{Blocker, Change, ChangeKind};
use sunset_types::{Lock, ModKey, Reason, ShadowedBy, Status};

/// "1 world is", "2 worlds are".
pub fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

/// What an update did to an instance.
pub fn updated(id: &str, updated: &Updated) -> String {
    let mut text = String::new();
    for jar in &updated.imported.added {
        let _ = writeln!(text, "Took in {} from mods/.", jar.path.display());
    }
    for jar in &updated.imported.skipped {
        let _ = writeln!(text, "Left {} alone: {}", jar.path.display(), jar.why);
    }
    for kept in &updated.recovered {
        let _ = writeln!(text, "Finished an earlier update, keeping {}.", kept.path.display());
    }
    match &updated.outcome {
        Outcome::UpToDate { passed_over } => {
            let _ = writeln!(text, "{id} is up to date.");
            text.push_str(&blockers(passed_over));
        }
        Outcome::Blocked(why) => {
            let _ = writeln!(text, "{id} can't be updated:");
            text.push_str(&blockers(why));
        }
        Outcome::NotBackedUp(worlds) => {
            let _ = writeln!(text, "{id} wasn't updated, as these worlds can't be backed up:");
            for world in worlds.iter() {
                let _ = writeln!(text, "  {}: {}", world.world.display(), world.why);
            }
        }
        Outcome::Unanswered => {
            let _ = writeln!(text, "{id} wasn't updated, as a question went unanswered.");
        }
        Outcome::Changed(changed) => {
            let _ = writeln!(text, "{id} is updated:");
            text.push_str(&self::changed(changed));
        }
    }
    text.trim_end().to_owned()
}

fn changed(changed: &Changed) -> String {
    let mut text = change(&changed.change);
    text.push('\n');
    if !changed.backups.is_empty() {
        let n = count(changed.backups.len(), "world was", "worlds were");
        let _ = writeln!(text, "  {n} backed up first.");
    }
    for kept in &changed.kept {
        let _ = writeln!(text, "  Your edits to {} were kept.", kept.path.display());
        if let Some(new) = &kept.pack_new {
            let _ = writeln!(text, "    The pack's own is at {}.", new.display());
        }
    }
    if !changed.pruned.is_empty() {
        let n = count(changed.pruned.len(), "old backup was", "old backups were");
        let _ = writeln!(text, "  {n} deleted.");
    }
    text.trim_end().to_owned()
}

/// What an update changes, one thing a line.
pub fn change(change: &Change) -> String {
    let mut text = String::new();
    if let Some((from, to)) = &change.game {
        let _ = match from {
            Some(from) => writeln!(text, "  Minecraft {from} → {to}"),
            None => writeln!(text, "  Minecraft {to}"),
        };
    }
    for m in &change.mods {
        let name = name(&change.lock, &m.key);
        let what = match &m.kind {
            ChangeKind::Added => "added".to_owned(),
            ChangeKind::Removed => "removed".to_owned(),
            ChangeKind::Updated { .. } => "updated".to_owned(),
            ChangeKind::Suspended(reason) => format!("suspended: {}", self::reason(reason)),
            ChangeKind::Restored => "back again".to_owned(),
            ChangeKind::Shadowed(ShadowedBy::Pack(_)) => "left out: the pack has it".to_owned(),
            ChangeKind::Shadowed(ShadowedBy::Mod(other)) => {
                format!("left out: {} is the same mod", self::name(&change.lock, other))
            }
            ChangeKind::Disabled => "turned off".to_owned(),
        };
        let _ = writeln!(text, "  {name}: {what}");
    }
    for file in &change.manual_downloads {
        let _ = writeln!(text, "  {}: has to be downloaded by hand", name(&change.lock, &file.key));
    }
    if text.is_empty() {
        text.push_str("  Nothing that shows: the lock is written again.\n");
    }
    text.push_str(&blockers(&change.passed_over));
    text.trim_end().to_owned()
}

fn blockers(blockers: &[Blocker]) -> String {
    let mut text = String::new();
    for blocker in blockers {
        let _ = match &blocker.game {
            Some(game) => writeln!(text, "  Minecraft {game} isn't taken: {}", blocker.why),
            None => writeln!(text, "  {}", blocker.why),
        };
    }
    text
}

pub fn reason(reason: &Reason) -> String {
    match reason {
        Reason::NoVersionFor(game) => format!("no version for Minecraft {game}"),
        Reason::NoLoaderFor(game) => format!("no loader for Minecraft {game}"),
        Reason::Needs(key) => format!("needs {key}, which isn't there"),
        Reason::NeedsMod(id) => format!("needs a version of {id} that fits"),
        Reason::IncompatibleWith(key) => format!("can't run with {key}"),
        Reason::PackSuspended => "the pack is suspended".to_owned(),
    }
}

/// A mod by its jar's mod id or file name, which say more than its key.
pub fn name(lock: &Lock, key: &ModKey) -> String {
    let from_mod = lock
        .mods
        .iter()
        .find(|m| m.key == *key)
        .and_then(|m| m.mod_id.clone().or_else(|| m.file_name.as_ref().map(|f| f.to_string())));
    let packs = lock.resource_packs.iter().chain(&lock.shader_packs);
    let from_pack = || {
        packs
            .clone()
            .find(|p| p.key == *key)
            .and_then(|p| p.file_name.as_ref())
            .map(|f| f.to_string())
    };
    from_mod.or_else(from_pack).unwrap_or_else(|| key.to_string())
}

/// One line about an installed instance: its game, loader and content.
pub fn installed(lock: &Lock) -> String {
    let mut parts = vec![format!("Minecraft {}", lock.game.version)];
    if let Some(loader) = &lock.loader {
        parts.push(format!("{:?} {}", loader.kind, loader.version));
    }
    let active = lock.mods.iter().filter(|m| m.status == Status::Active).count();
    let suspended = lock.mods.iter().filter(|m| m.status == Status::Suspended).count();
    if active > 0 {
        parts.push(count(active, "mod", "mods"));
    }
    if suspended > 0 {
        parts.push(format!("{suspended} suspended"));
    }
    let packs = lock.resource_packs.len() + lock.shader_packs.len();
    if packs > 0 {
        parts.push(count(packs, "pack", "packs"));
    }
    if lock.game.held {
        parts.push("held".to_owned());
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_agree() {
        assert_eq!(count(1, "world is", "worlds are"), "1 world is");
        assert_eq!(count(3, "world is", "worlds are"), "3 worlds are");
    }
}
