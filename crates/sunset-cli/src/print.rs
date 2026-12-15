// SPDX-License-Identifier: GPL-2.0-or-later
//! Results, in words.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use sunset_core::{
    Added, Changed, EULA, ExportKind, Exported, GameSet, Kind, LoaderSet, Of, Outcome, Project,
    Removed, Repaired, RolledBack, Searched, Updated,
};
use sunset_instance::{Instance, NotBackedUp, OURS, WhySkipped};
use sunset_resolve::{Blocker, Change, ChangeKind, ContentChange, Diff};
use sunset_store::Health;
use sunset_types::{
    Droppable, GamePolicy, Loader, LoaderPolicy, LoaderSpec, Lock, ModKey, PackStatus, Reason,
    ShadowedBy, Source, Spec, Status,
};

/// "1 world is", "2 worlds are".
pub fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

/// A size to read, to two or three digits: "5 B", "340 KiB", "1.2 GiB".
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    match (unit, size < 10.0) {
        (0, _) => format!("{bytes} B"),
        (_, true) => format!("{size:.1} {}", UNITS[unit]),
        (_, false) => format!("{size:.0} {}", UNITS[unit]),
    }
}

/// What deleting an instance named `id` takes away, to say before asking.
pub fn to_delete(id: &str, instance: &Instance) -> String {
    let backups = instance.all_backups().unwrap_or_default();
    let backups = match backups.len() {
        0 => None,
        n => {
            let size = size(backups.iter().map(|b| b.size).sum());
            Some(format!("{} ({size})", count(n, "backup of a world", "backups of worlds")))
        }
    };
    if instance.is_portable() {
        let mut text = format!("This takes the launcher's files out of {id} for good: its {OURS}/");
        if let Some(backups) = backups {
            let _ = write!(text, ", with {backups}");
        }
        text.push_str(". The server's own files stay, its world among them.");
        return text;
    }
    let name = match instance.spec() {
        Ok(spec) => format!("{} ({id})", spec.name),
        Err(_) => id.to_owned(),
    };
    let mut text =
        format!("This deletes {name} for good: everything in {}", instance.folder().display());
    let worlds = instance.worlds().unwrap_or_default();
    if !worlds.is_empty() {
        let names: Vec<_> = worlds.iter().map(|w| w.name.to_string_lossy()).collect();
        let _ = match names.as_slice() {
            [one] => write!(text, ", with its world {one}"),
            all => write!(text, ", with its {} worlds ({})", all.len(), all.join(", ")),
        };
    }
    if let Some(backups) = backups {
        let _ = write!(text, ", and {backups}");
    }
    text.push('.');
    text
}

/// What a search found on each platform, and how to add it. `fits` names the
/// instance it was narrowed to.
pub fn searched(searched: &Searched, fits: Option<&str>) -> String {
    let mut text = String::new();
    if let Some(id) = fits {
        let mut narrowed = Vec::new();
        if let Some(game) = &searched.game {
            narrowed.push(format!("Minecraft {game}"));
        }
        if let Some(kind) = searched.loader {
            narrowed.push(loader(kind).to_owned());
        }
        let _ = match narrowed.is_empty() {
            true => writeln!(text, "{id} has no game version yet to narrow it to.\n"),
            false => writeln!(text, "Only what fits {id}: {}.\n", narrowed.join(", ")),
        };
    }
    let mut any = false;
    for (on, found) in &searched.found {
        let platform = platform(*on);
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                let _ = writeln!(text, "{platform} couldn't be searched: {error}.\n");
                continue;
            }
        };
        let _ = match (found.total, found.hits.len() as u64) {
            (0, _) => writeln!(text, "{platform} has nothing that matches.\n"),
            (total, shown) if total > shown => {
                writeln!(text, "{platform}, {} found; the first {shown}:", thousands(total))
            }
            (total, _) => writeln!(text, "{platform}, {total} found:"),
        };
        let typed: Vec<String> = found.hits.iter().map(|hit| to_add(&hit.project)).collect();
        let width = typed.iter().map(|t| t.chars().count()).max().unwrap_or(0);
        for (hit, typed) in found.hits.iter().zip(&typed) {
            any = true;
            let mut about = format!("{}, {}", hit.project.title, kind_word(hit.project.kind));
            if !hit.author.is_empty() {
                let _ = write!(about, " by {}", hit.author);
            }
            let _ = write!(about, " ({} downloads)", short_count(hit.downloads));
            let _ = writeln!(text, "  {typed:width$}  {about}");
            let description = one_line(&hit.description, 100);
            if !description.is_empty() {
                let _ = writeln!(text, "  {:width$}  {description}", "");
            }
        }
        if !found.hits.is_empty() {
            text.push('\n');
        }
    }
    if any {
        let id = fits.unwrap_or("<instance>");
        let _ = write!(text, "`sunset add {id} <what's on the left>` adds one.");
    }
    text.trim_end().to_owned()
}

/// What `sunset add` takes for a project, as short as it can be and still
/// name only that one.
fn to_add(project: &Project) -> String {
    let slug = &project.slug;
    let plain = !slug.is_empty() && !slug.contains([':', '/', '\\']) && slug != "." && slug != "..";
    match (&project.key, project.kind) {
        (ModKey::Modrinth(_), _) if plain => slug.clone(),
        (ModKey::Modrinth(id), _) => format!("mr:{id}"),
        // A CurseForge slug is only unique for its kind, and a mod is looked
        // for first.
        (ModKey::CurseForge(_), Kind::Mod) if plain => format!("cf:{slug}"),
        (ModKey::CurseForge(_), Kind::ResourcePack) if plain => format!("cf:rp:{slug}"),
        (ModKey::CurseForge(_), Kind::ShaderPack) if plain => format!("cf:sp:{slug}"),
        (ModKey::CurseForge(_), Kind::Modpack) if plain => format!("cf:mp:{slug}"),
        (ModKey::CurseForge(id), _) => format!("cf:{id}"),
        (key, _) => key.to_string(),
    }
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Mod => "a mod",
        Kind::Modpack => "a modpack",
        Kind::ResourcePack => "a resource pack",
        Kind::ShaderPack => "a shader pack",
        Kind::Other => "something else, which can't be added",
    }
}

/// "999", "12k", "1.2M", "258M".
fn short_count(n: u64) -> String {
    let (n, unit) = match n {
        0..1_000 => return n.to_string(),
        1_000..1_000_000 => (n as f64 / 1e3, "k"),
        1_000_000..1_000_000_000 => (n as f64 / 1e6, "M"),
        _ => (n as f64 / 1e9, "G"),
    };
    match n < 10.0 {
        true => format!("{n:.1}{unit}"),
        false => format!("{n:.0}{unit}"),
    }
}

/// "1,234,567".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `text` on one line, cut to `most` characters.
fn one_line(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.chars().count() > most {
        true => format!("{}…", line.chars().take(most - 1).collect::<String>().trim_end()),
        false => line,
    }
}

/// What adding a pack did.
pub fn pack_added(added: &Added) -> String {
    let mut text = format!("Added the modpack {}.", added.title);
    if let Some(kind) = added.loader {
        text.push_str(&format!(" It runs on {}, so the instance does too.", loader(kind)));
    }
    if added.follows {
        text.push_str(" The game version follows the pack's.");
    }
    text
}

/// An instance's pack, as `instance.toml` and the lock say.
pub fn pack(id: &str, spec: &Spec, lock: Option<&Lock>) -> String {
    let Some(pack) = &spec.pack else {
        return format!("{id} has no modpack. `sunset add {id} <pack>` adds one.");
    };
    let mut text = format!("{id}'s modpack is {}.", pack.key);
    let locked = lock.and_then(|l| l.pack.as_ref()).filter(|l| l.key == pack.key);
    let _ = match locked {
        Some(locked) if locked.status == PackStatus::Active => {
            write!(text, "\nVersion {} is installed.", locked.version_number)
        }
        Some(locked) => write!(
            text,
            "\nVersion {} is suspended: the instance runs without it for now.",
            locked.version_number
        ),
        None => write!(text, "\nIt isn't installed yet."),
    };
    if spec.game.policy == GamePolicy::FollowPack {
        text.push_str("\nThe game version follows the pack's.");
    }
    if !pack.disabled.is_empty() {
        let _ = write!(text, "\nTurned off: {}.", pack.disabled.join(", "));
    }
    text
}

/// What taking a pack away did.
pub fn pack_removed(id: &str, removed: &Removed) -> String {
    let mut text = format!("{id} no longer has the modpack {}.", removed.key);
    let _ = match &removed.pinned {
        Some(Some(game)) => write!(text, " Its game version stays on {game}."),
        Some(None) => write!(text, " Its game version follows the latest release."),
        None => Ok(()),
    };
    let _ = write!(text, "\n`sunset update {id}` removes its mods and files.");
    text
}

/// What taking a pack away with `sunset remove` did; `name` is what it's called.
pub fn pack_taken(name: &str, removed: &Removed) -> String {
    let mut text = format!("Removed the modpack {name}.");
    let _ = match &removed.pinned {
        Some(Some(game)) => write!(text, " The game version stays on {game}."),
        Some(None) => write!(text, " The game version follows the latest release."),
        None => Ok(()),
    };
    text
}

/// What an update did to an instance.
pub fn updated(id: &str, updated: &Updated) -> String {
    let mut text = String::new();
    for jar in &updated.imported.added {
        let _ = writeln!(text, "Took in {} from mods/.", jar.path.display());
    }
    for jar in &updated.imported.skipped {
        let path = jar.path.display();
        let _ = match jar.why {
            WhySkipped::Damaged => writeln!(
                text,
                "Found {path} damaged: it's set aside, with .changed added to its name, and \
                 placed again."
            ),
            _ => writeln!(text, "Left {path} alone: {}", jar.why),
        };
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
        Outcome::Held => {
            let _ =
                writeln!(text, "{id} is held by a rollback: `sunset resume {id}` lets it update.");
        }
        Outcome::NotBackedUp(worlds) => {
            let _ = writeln!(text, "{id} wasn't updated, as {}", not_backed_up(worlds));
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

/// What `sunset loader` changed.
pub fn loader_set(id: &str, set: &LoaderSet) -> String {
    let runs = match &set.new {
        None => "vanilla".to_owned(),
        Some(LoaderSpec { kind, policy: LoaderPolicy::Exact, version: Some(version) }) => {
            format!("{} {version}", loader(*kind))
        }
        Some(spec) => format!("the latest {}", loader(spec.kind)),
    };
    if !set.changed() {
        return format!("{id} already runs {runs}: nothing changed.");
    }
    let mut text = format!("{id} runs {runs} from its next update.");
    if set.new.is_none() && set.mods > 0 {
        let mods = count(set.mods, "mod is", "mods are");
        let _ = write!(text, " Its {mods} kept, for when it has a loader again.");
    }
    let _ = match set.held {
        true => write!(text, "\nIt's held by a rollback: `sunset resume {id}` lets it update."),
        false => write!(text, "\n`sunset update {id}` makes it now, or its next launch does."),
    };
    text
}

/// What a mark says, but the guess.
pub fn droppable(droppable: Droppable) -> &'static str {
    match droppable {
        Droppable::Yes => "marked droppable",
        Droppable::No => "marked required",
        Droppable::Auto => "guessed about",
    }
}

/// Said when snapshots are chosen.
pub const SNAPSHOTS: &str = "Snapshots change how worlds are saved more often than releases do, \
    and a world opened in a newer version can't go back: keep the backups made before each new \
    one. Few mods support snapshots, so mods will often be suspended until they catch up.";

/// What the game version was set to.
pub fn game_set(id: &str, set: &GameSet) -> String {
    let plays = match (set.new.policy, &set.new.version) {
        (GamePolicy::LatestRelease, _) => "follows the latest release".to_owned(),
        (GamePolicy::LatestSnapshot, _) => "follows the latest snapshot".to_owned(),
        (GamePolicy::FollowPack, _) => "follows its modpack's game version".to_owned(),
        (GamePolicy::Exact, Some(version)) => format!("stays on Minecraft {version}"),
        (GamePolicy::Exact, None) => "stays on the version it has".to_owned(),
    };
    if !set.changed() {
        return format!("{id} already {plays}: nothing changed.");
    }
    let mut text = format!("{id} {plays} from its next update.");
    if set.older
        && let Some(installed) = &set.installed
    {
        let _ = write!(
            text,
            "\nThat's older than {installed}, which it has now. A world opened in {installed} may \
             not open in an older version: launching warns about those, and offers their backups."
        );
    }
    if set.snapshot {
        let _ = write!(text, "\n{SNAPSHOTS}");
    }
    let _ = match set.held {
        true => write!(text, "\nIt's held by a rollback: `sunset resume {id}` lets it update."),
        false => write!(text, "\n`sunset update {id}` makes it now, or its next launch does."),
    };
    text
}

/// What a rollback did.
pub fn rolled_back(id: &str, rolled_back: &RolledBack) -> String {
    match rolled_back {
        RolledBack::Done(changed) => {
            let mut text = format!(
                "{id} is back to what it had before, and held there until `sunset resume {id}`:\n"
            );
            text.push_str(&self::changed(changed));
            if changed.change.diff.game.is_some() {
                text.push_str("\nWorlds weren't rolled back.");
            }
            text
        }
        RolledBack::NotBackedUp(worlds) => {
            format!("{id} wasn't rolled back, as {}", not_backed_up(worlds))
        }
        RolledBack::Unanswered => {
            format!("{id} wasn't rolled back, as a question went unanswered.")
        }
    }
}

fn not_backed_up(worlds: &[NotBackedUp]) -> String {
    let mut text = "these worlds can't be backed up:".to_owned();
    for world in worlds {
        let _ = write!(text, "\n  {}: {}", world.world.display(), world.why);
    }
    text
}

fn changed(changed: &Changed) -> String {
    let mut text = change(&changed.change);
    text.push('\n');
    if !changed.backups.is_empty() {
        let n = count(changed.backups.len(), "world was", "worlds were");
        let _ = writeln!(text, "  {n} backed up first.");
    }
    if !changed.turned_off.is_empty() {
        let _ = writeln!(text, "  Turned off in the pack: {}.", changed.turned_off.join(", "));
    }
    let in_mods =
        |path: &&String| path.split('/').next().is_some_and(|f| f.to_uppercase() == "MODS");
    let (mods, eula): (Vec<&String>, Vec<_>) = changed.left_out.iter().partition(in_mods);
    if !mods.is_empty() {
        let mods: Vec<&str> = mods.iter().map(|p| p.as_str()).collect();
        let _ = writeln!(
            text,
            "  Left out of the pack's mods/, as the loader wouldn't read them: {}.",
            mods.join(", ")
        );
    }
    if !changed.unsupported.is_empty() {
        let _ = writeln!(
            text,
            "  Left out of the pack, as the launcher can't install them: {}.",
            changed.unsupported.join(", ")
        );
    }
    // The only other thing left out.
    for path in eula {
        let _ = writeln!(text, "  Left out the pack's {path}: only you can accept Mojang's EULA.");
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
    if let Some(why) = &changed.unplaced {
        let _ = writeln!(
            text,
            "  Warning: its jars and start scripts aren't updated yet ({why}): the next launch \
             does it, and until then, start.sh and start.bat may not start it."
        );
    }
    text.trim_end().to_owned()
}

/// What an update changes, one thing a line.
pub fn change(change: &Change) -> String {
    let mut text = diff(&change.diff);
    if text.is_empty() {
        text.push_str("  Nothing that shows: the lock is written again.\n");
    }
    text.push_str(&blockers(&change.passed_over));
    for warning in &change.warnings {
        let _ = writeln!(text, "  Warning: {warning}.");
    }
    text.trim_end().to_owned()
}

/// What differs, one thing a line, with each list under a heading.
pub fn diff(diff: &Diff) -> String {
    let mut text = String::new();
    if let Some((from, to)) = &diff.game {
        let _ = match from {
            Some(from) => writeln!(text, "  Minecraft {from} → {to}"),
            None => writeln!(text, "  Minecraft {to}"),
        };
    }
    if let Some((from, to)) = &diff.loader {
        let _ = match (from, to) {
            (Some(from), Some(to)) if from.kind == to.kind => {
                writeln!(text, "  {} {} → {}", loader(to.kind), from.version, to.version)
            }
            (Some(from), Some(to)) => writeln!(
                text,
                "  {} {} → {} {}",
                loader(from.kind),
                from.version,
                loader(to.kind),
                to.version
            ),
            (None, Some(to)) => writeln!(text, "  {} {}", loader(to.kind), to.version),
            (Some(from), None) => {
                writeln!(text, "  {} {} → none: it runs vanilla", loader(from.kind), from.version)
            }
            (None, None) => Ok(()),
        };
    }
    let mods: Vec<_> =
        diff.mods.iter().map(|m| (m.name.as_str(), m.version.as_deref(), &m.kind)).collect();
    let lists = [
        ("Pack", content(&diff.pack)),
        ("Mods", mods),
        ("Resource packs", content(&diff.resource_packs)),
        ("Shader packs", content(&diff.shader_packs)),
    ];
    for (heading, list) in lists.iter().filter(|(_, list)| !list.is_empty()) {
        let _ = writeln!(text, "  {heading}:");
        for (name, version, kind) in list {
            let _ = writeln!(text, "    {name}: {}", self::kind(kind, *version));
        }
    }
    text
}

fn content(list: &[ContentChange]) -> Vec<(&str, Option<&str>, &ChangeKind)> {
    list.iter().map(|c| (c.name.as_str(), c.version.as_deref(), &c.kind)).collect()
}

/// What happened to one, which has `version` now.
fn kind(kind: &ChangeKind, version: Option<&str>) -> String {
    match (kind, version) {
        (ChangeKind::Added, Some(version)) => format!("added, {version}"),
        (ChangeKind::Restored, Some(version)) => format!("back again, {version}"),
        _ => what(kind),
    }
}

fn what(kind: &ChangeKind) -> String {
    match kind {
        ChangeKind::Added => "added".to_owned(),
        ChangeKind::Removed => "removed".to_owned(),
        ChangeKind::Updated { from: Some(from), to: Some(to) } => format!("{from} → {to}"),
        ChangeKind::Updated { .. } => "another version".to_owned(),
        ChangeKind::Suspended(reason) => format!("suspended: {}", self::reason(reason)),
        ChangeKind::Restored => "back again".to_owned(),
        ChangeKind::Shadowed(ShadowedBy::Pack(_)) => "left out: the pack has it".to_owned(),
        ChangeKind::Shadowed(ShadowedBy::Mod(other)) => {
            format!("left out: {other} is the same mod")
        }
        ChangeKind::Disabled => "turned off".to_owned(),
        ChangeKind::OtherSide => "not for this side, so not installed".to_owned(),
    }
}

pub fn loader(loader: Loader) -> &'static str {
    match loader {
        Loader::Fabric => "Fabric",
        Loader::NeoForge => "NeoForge",
    }
}

pub fn blockers(blockers: &[Blocker]) -> String {
    let mut text = String::new();
    for blocker in blockers {
        let _ = match &blocker.game {
            Some(game) => writeln!(text, "  Minecraft {game} isn't taken: {}", blocker.why),
            None => writeln!(text, "  {}", blocker.why),
        };
    }
    text
}

/// What an export made, and how to run it. `folder` is how to name it to `sunset`.
pub fn exported(id: &str, folder: &str, exported: &Exported, accepted_eula: bool) -> String {
    let mut text = match &exported.lock {
        Some(lock) => format!("Put {id} into {folder}: {}.", installed(lock)),
        None => format!(
            "Put {id} into {folder}, as sunset/instance.toml alone: `sunset launch {folder}` \
             installs it when it first starts it."
        ),
    };
    // The EULA is said below.
    let left_out: Vec<&str> =
        exported.left_out.iter().map(String::as_str).filter(|path| *path != "eula.txt").collect();
    if !left_out.is_empty() {
        let _ = write!(text, "\nLeft out: {}.", left_out.join(", "));
    }
    let _ = match (exported.kind, exported.java) {
        (ExportKind::Standalone, Some(java)) => write!(
            text,
            "\nIt runs on Java {java} or newer, with start.sh, or start.bat on Windows. \
             JAVA can say which java that is, and what is given to a script goes to the server. \
             `sunset launch {folder}` runs it too, and `sunset update {folder}` keeps its jars \
             and scripts up to date."
        ),
        (ExportKind::Online, _) => Ok(()),
        _ => write!(
            text,
            "\nIt runs with `sunset launch {folder}`, or with start.sh, or start.bat on Windows, \
             which run the sunset in its sunset/bin/ if it has one, or else the one on the PATH."
        ),
    };
    match accepted_eula {
        true => text.push_str("\nIts eula.txt accepts Minecraft's EULA."),
        false => {
            let _ = write!(
                text,
                "\nIt stops when first started, until eula=true in its eula.txt accepts \
                 Minecraft's EULA ({EULA})."
            );
        }
    }
    text
}

/// What a repair found, and what it did about it. Paths are shown from the
/// instance's game folder `game` or the launcher's data folder `data`, if
/// they're in one.
pub fn repaired(id: &str, repaired: &Repaired, game: &Path, data: &Path) -> String {
    let show = |path: &Path| {
        let short = path.strip_prefix(game).or_else(|_| path.strip_prefix(data));
        short.unwrap_or(path).display().to_string()
    };
    let fix = !repaired.report_only;
    if repaired.all_good() {
        return match fix {
            true => format!("{id} was as it should be."),
            false => format!("{id} is as it should be."),
        };
    }
    let mut text = match (fix, repaired.is_whole()) {
        (true, true) => format!("{id} is repaired:"),
        (true, false) => format!("{id} is only partly repaired:"),
        (false, _) => format!("{id} isn't as it should be:"),
    };
    for file in &repaired.stored {
        let of = match &file.of {
            Of::Content(key) => key.to_string(),
            Of::PackFile(path) => format!("The pack's {path}"),
        };
        let health = match file.health {
            Health::Missing => "missing",
            _ => "damaged",
        };
        let done = match (fix, file.repaired) {
            (false, _) => "",
            (true, true) => ", and got back",
            (true, false) => ", and can't be had again",
        };
        let _ = write!(text, "\n  {of}: {health} in the store{done}.");
    }
    match &repaired.assembled {
        Some(assembled) => {
            let (aside, placed) = match fix {
                true => ("Set aside, not as placed", "Placed"),
                false => ("Not as placed, to be set aside", "To be placed"),
            };
            list(&mut text, aside, &assembled.set_aside, show);
            list(&mut text, placed, &assembled.placed, show);
        }
        None => text.push_str(
            "\n  Nothing was placed in mods/ and the other folders, as the store lacks files.",
        ),
    }
    let (damaged, missing) = match fix {
        true => ("Damaged, and replaced", "Missing, and downloaded"),
        false => ("Damaged", "Missing"),
    };
    let unreplaced: Vec<&PathBuf> = repaired.unreplaced.iter().map(|(path, _)| path).collect();
    let others = |paths: &[PathBuf]| -> Vec<PathBuf> {
        paths.iter().filter(|p| !unreplaced.contains(p)).cloned().collect()
    };
    list(&mut text, damaged, &others(&repaired.damaged), show);
    list(&mut text, missing, &others(&repaired.missing), show);
    for (path, why) in &repaired.unreplaced {
        let _ = write!(text, "\n  Can't be replaced: {}: {why}", show(path));
    }
    if let Some(error) = &repaired.game {
        let _ = write!(text, "\n  Not all of the game's files and Java could be checked: {error}");
    }
    text
}

/// How many paths are shown before the rest are counted.
const SHOWN: usize = 10;

/// `paths`, as a line that says what they are, unless there are none.
fn list(text: &mut String, what: &str, paths: &[PathBuf], show: impl Fn(&Path) -> String) {
    if paths.is_empty() {
        return;
    }
    let _ = write!(text, "\n  {what}: ");
    let shown: Vec<String> = paths.iter().take(SHOWN).map(|p| show(p)).collect();
    text.push_str(&shown.join(", "));
    if paths.len() > SHOWN {
        let _ = write!(text, ", and {} more", paths.len() - SHOWN);
    }
    text.push('.');
}

pub fn reason(reason: &Reason) -> String {
    match reason {
        Reason::NoVersionFor(game) => format!("no version for Minecraft {game}"),
        Reason::NoLoaderFor(game) => format!("no loader for Minecraft {game}"),
        Reason::NoLoader => "kept until the instance has a loader again".to_owned(),
        Reason::Needs(key) => format!("needs {key}, which isn't there"),
        Reason::NeedsMod(id) => format!("needs a version of {id} that fits"),
        Reason::IncompatibleWith(key) => format!("can't run with {key}"),
        Reason::PackSuspended => "the pack is suspended".to_owned(),
    }
}

/// One line about an installed instance: its game, loader and content.
pub fn installed(lock: &Lock) -> String {
    let mut parts = vec![format!("Minecraft {}", lock.game.version)];
    if let Some(loader) = &lock.loader {
        parts.push(format!("{} {}", self::loader(loader.kind), loader.version));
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

/// Where a project is.
pub fn platform(on: Source) -> &'static str {
    match on {
        Source::Modrinth => "Modrinth",
        Source::CurseForge => "CurseForge",
        Source::Local => "this computer",
    }
}

#[cfg(test)]
mod tests {
    use sunset_core::{Found, Hit, SearchError};

    use super::*;

    #[test]
    fn numbers_are_short() {
        assert_eq!(short_count(999), "999");
        assert_eq!(short_count(12_345), "12k");
        assert_eq!(short_count(1_234_567), "1.2M");
        assert_eq!(short_count(258_050_739), "258M");
        assert_eq!(thousands(90), "90");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(one_line("a\n b  c", 10), "a b c");
        assert_eq!(one_line("abcdef ghij", 8), "abcdef…");
    }

    #[test]
    fn what_to_add_names_only_that_one() {
        let project = |key: &str, slug: &str, kind| Project {
            key: key.parse().unwrap(),
            slug: slug.into(),
            title: String::new(),
            kind,
        };
        assert_eq!(to_add(&project("mr:AANobbMI", "sodium", Kind::Mod)), "sodium");
        assert_eq!(to_add(&project("mr:AANobbMI", "", Kind::Mod)), "mr:AANobbMI");
        assert_eq!(to_add(&project("cf:394468", "sodium", Kind::Mod)), "cf:sodium");
        assert_eq!(to_add(&project("cf:12", "fresh", Kind::ResourcePack)), "cf:rp:fresh");
        assert_eq!(to_add(&project("cf:13", "bsl", Kind::ShaderPack)), "cf:sp:bsl");
        assert_eq!(to_add(&project("cf:14", "atm", Kind::Modpack)), "cf:mp:atm");
        assert_eq!(to_add(&project("cf:15", "world", Kind::Other)), "cf:15");
    }

    #[test]
    fn searches_say_how_to_add_and_what_failed() {
        let hit = Hit {
            project: Project {
                key: "mr:AANobbMI".parse().unwrap(),
                slug: "sodium".into(),
                title: "Sodium".into(),
                kind: Kind::Mod,
            },
            description: "Fast.\nVery.".into(),
            author: "jellysquid3".into(),
            downloads: 258_050_739,
        };
        let searched = Searched {
            game: Some("26.1".into()),
            loader: Some(Loader::Fabric),
            found: vec![
                (Source::Modrinth, Ok(Found { hits: vec![hit], total: 1200 })),
                (Source::CurseForge, Err(SearchError::NoKey("settings.toml".into()))),
            ],
        };
        assert_eq!(
            searched_text(&searched),
            "Only what fits x: Minecraft 26.1, Fabric.\n\n\
             Modrinth, 1,200 found; the first 1:\n  \
             sodium  Sodium, a mod by jellysquid3 (258M downloads)\n          \
             Fast. Very.\n\n\
             CurseForge couldn't be searched: it needs an API key, and this build has none: \
             give one as `api-key` under `[curseforge]` in settings.toml.\n\n\
             `sunset add x <what's on the left>` adds one."
        );
    }

    fn searched_text(searched: &Searched) -> String {
        self::searched(searched, Some("x"))
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!(size(5), "5 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1024), "1.0 KiB");
        assert_eq!(size(340 * 1024 + 100), "340 KiB");
        assert_eq!(size(1288490189), "1.2 GiB");
    }

    #[test]
    fn counts_agree() {
        assert_eq!(count(1, "world is", "worlds are"), "1 world is");
        assert_eq!(count(3, "world is", "worlds are"), "3 worlds are");
    }
}
