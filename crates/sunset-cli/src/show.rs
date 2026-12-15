// SPDX-License-Identifier: GPL-2.0-or-later
//! `sunset show`: an instance as `instance.toml` and its lock say, without
//! asking any platform. Things go by their files' names, as updates name them.

use std::fmt::Write;
use std::path::Path;

use sunset_types::{
    Droppable, GamePolicy, Group, LoaderPolicy, Lock, LockedContent, LockedMod, ModKey, ModSpec,
    PackStatus, ShadowedBy, Side, Spec, Status, VersionPolicy,
};

use crate::print::{count, droppable, loader, reason};

/// Everything about an instance, the one named `id` in `folder`.
pub fn shown(id: &str, folder: &Path, spec: &Spec, lock: Option<&Lock>) -> String {
    let mut text = match spec.game.side {
        Side::Client => format!("{} ({id})\n", spec.name),
        Side::Server => format!("{}, a server ({id})\n", spec.name),
    };
    let _ = writeln!(text, "  In {}", folder.display());
    let _ = writeln!(text, "  {}", game(spec, lock));
    if let Some(line) = self::loader_line(spec, lock) {
        let _ = writeln!(text, "  {line}");
    }
    if let Some(account) = &spec.account {
        let _ = writeln!(text, "  Played by the account {account}.");
    }
    if lock.is_some_and(|l| l.game.held) {
        let _ = writeln!(text, "  Held by a rollback: `sunset resume {id}` lets it update.");
    }
    if let Some(line) = pack(id, spec, lock) {
        let _ = writeln!(text, "  {line}");
    }

    let no_mods = Vec::new();
    let locked = lock.map_or(&no_mods, |l| &l.mods);
    let user: Vec<&LockedMod> = locked.iter().filter(|m| m.group == Group::User).collect();
    let rows = mods(&spec.mods, &user);
    section(&mut text, "Mods", &rows);
    let mut from_pack: Vec<Row> = locked
        .iter()
        .filter(|m| m.group == Group::Pack)
        .map(|m| Row::locked_mod(m, None))
        .collect();
    from_pack.sort_by_cached_key(|row| row.name.to_lowercase());
    section(&mut text, "From the modpack", &from_pack);
    let no_content = Vec::new();
    let (resource, shader) = match lock {
        Some(lock) => (&lock.resource_packs, &lock.shader_packs),
        None => (&no_content, &no_content),
    };
    section(&mut text, "Resource packs", &content(&spec.resource_packs, resource));
    section(&mut text, "Shader packs", &content(&spec.shader_packs, shader));
    let nothing = rows.is_empty()
        && from_pack.is_empty()
        && spec.resource_packs.is_empty()
        && spec.shader_packs.is_empty()
        && resource.is_empty()
        && shader.is_empty();
    if nothing && spec.pack.is_none() {
        let _ = write!(text, "\nIt has no mods or packs. `sunset add {id} <project>` adds them.");
    }
    if lock.is_none() {
        let _ = write!(text, "\n`sunset update {id}` installs it, or its first launch does.");
    }
    text.trim_end().to_owned()
}

fn game(spec: &Spec, lock: Option<&Lock>) -> String {
    let policy = match (spec.game.policy, &spec.game.version) {
        (GamePolicy::LatestRelease, _) => "following the latest release".to_owned(),
        (GamePolicy::LatestSnapshot, _) => "following the latest snapshot".to_owned(),
        (GamePolicy::FollowPack, _) => "following the modpack".to_owned(),
        (GamePolicy::Exact, Some(version)) => format!("staying on {version}"),
        (GamePolicy::Exact, None) => "staying where it is".to_owned(),
    };
    match lock {
        Some(lock) => format!("Minecraft {}, {policy}.", lock.game.version),
        None => format!("Minecraft, not installed yet, {policy}."),
    }
}

/// `None` for an instance that runs vanilla and always has.
fn loader_line(spec: &Spec, lock: Option<&Lock>) -> Option<String> {
    let installed = lock.and_then(|l| l.loader.as_ref());
    let Some(wanted) = &spec.loader else {
        return installed.map(|was| {
            let was = format!("{} {}", loader(was.kind), was.version);
            format!("Vanilla from its next update, which takes {was} away.")
        });
    };
    let policy = match (wanted.policy, &wanted.version) {
        (LoaderPolicy::Exact, Some(version)) => format!("staying on {version}"),
        _ => "following the latest".to_owned(),
    };
    let name = loader(wanted.kind);
    Some(match installed {
        Some(was) if was.kind == wanted.kind => format!("{name} {}, {policy}.", was.version),
        Some(was) => format!(
            "{name}, {policy}, from its next update; {} {} until then.",
            loader(was.kind),
            was.version
        ),
        None => format!("{name}, not installed yet, {policy}."),
    })
}

fn pack(id: &str, spec: &Spec, lock: Option<&Lock>) -> Option<String> {
    let installed = lock.and_then(|l| l.pack.as_ref());
    let Some(wanted) = &spec.pack else {
        return installed.map(|was| format!("The modpack {} goes with its next update.", was.key));
    };
    let marked = match wanted.droppable {
        Droppable::Auto => String::new(),
        how => format!("It's {}. ", droppable(how)),
    };
    let more = format!("{marked}`sunset pack {id}` says more.");
    Some(match installed.filter(|l| l.key == wanted.key) {
        Some(l) => {
            let files = match l.files.len() {
                0 => String::new(),
                n => format!(", with {}", count(n, "file of its own", "files of its own")),
            };
            match l.status {
                PackStatus::Active => {
                    format!("The modpack {}, version {}{files}. {more}", l.key, l.version_number)
                }
                PackStatus::Suspended => format!(
                    "The modpack {}, version {}{files}, suspended: it runs without it for \
                     now. {more}",
                    l.key, l.version_number
                ),
            }
        }
        None => format!("The modpack {}, not installed yet. {more}", wanted.key),
    })
}

/// A line of a section: what it is, the version it has, its key, and anything
/// to say about it.
struct Row {
    name: String,
    version: String,
    key: String,
    note: Option<String>,
}

impl Row {
    /// One the lock has. `wanted` is how `instance.toml` lists it, if it does.
    fn locked_mod(m: &LockedMod, wanted: Option<&ModSpec>) -> Self {
        let name = match (&m.file_name, &m.mod_id) {
            (Some(file), _) => file.to_string(),
            (None, Some(id)) => id.clone(),
            (None, None) => m.key.to_string(),
        };
        let shadowed = m.shadowed_by.as_ref();
        let note = status(m.status, m.reason.as_ref(), shadowed);
        Self::with(name, m.version_number.clone(), &m.key, note, wanted)
    }

    fn locked_content(c: &LockedContent, wanted: Option<&ModSpec>) -> Self {
        let name = c.file_name.as_ref().map_or_else(|| c.key.to_string(), |f| f.to_string());
        let note = status(c.status, c.reason.as_ref(), None);
        Self::with(name, c.version_number.clone(), &c.key, note, wanted)
    }

    fn with(
        name: String,
        version: Option<String>,
        key: &ModKey,
        note: Option<String>,
        wanted: Option<&ModSpec>,
    ) -> Self {
        let mut notes: Vec<String> = note.into_iter().collect();
        if let Some(wanted) = wanted {
            notes.extend(policy(wanted));
        }
        let note = (!notes.is_empty()).then(|| notes.join("; "));
        Self { name, version: version.unwrap_or_default(), key: key.to_string(), note }
    }

    /// One `instance.toml` lists that isn't installed.
    fn wanted(m: &ModSpec) -> Self {
        // Without a file's name, it goes by its key alone.
        let (name, key) = match &m.file_name {
            Some(file) => (file.to_string(), m.key.to_string()),
            None => (m.key.to_string(), String::new()),
        };
        let not_yet = match m.enabled {
            true => "not installed yet",
            false => "turned off",
        };
        let mut notes = vec![not_yet.to_owned()];
        notes.extend(policy(m));
        let note = Some(notes.join("; "));
        Self { name, version: String::new(), key, note }
    }
}

/// What a version policy other than the latest says, and a mark.
fn policy(m: &ModSpec) -> Vec<String> {
    let policy = match (&m.policy, &m.version) {
        (VersionPolicy::Latest, _) => None,
        (VersionPolicy::Exact, Some(version)) => Some(format!("pinned to {version}")),
        (VersionPolicy::Exact, None) => Some("pinned".to_owned()),
        (VersionPolicy::Range(range), _) => Some(format!("only {range}")),
    };
    let marked = (m.droppable != Droppable::Auto).then(|| droppable(m.droppable).to_owned());
    policy.into_iter().chain(marked).collect()
}

fn status(
    status: Status,
    reason: Option<&sunset_types::Reason>,
    shadowed: Option<&ShadowedBy>,
) -> Option<String> {
    match status {
        Status::Active => None,
        Status::Suspended => Some(match reason {
            Some(why) => format!("suspended: {}", self::reason(why)),
            None => "suspended".to_owned(),
        }),
        Status::Shadowed => Some(match shadowed {
            Some(ShadowedBy::Mod(other)) => format!("left out: {other} is the same mod"),
            _ => "left out: the modpack has it".to_owned(),
        }),
        Status::Disabled => Some("turned off".to_owned()),
        Status::OtherSide => Some("not for this side, so not installed".to_owned()),
    }
}

/// The mods the user added: those installed, then those not yet. What the lock
/// has that `instance.toml` doesn't is another's dependency, or goes with the
/// next update.
fn mods(wanted: &[ModSpec], locked: &[&LockedMod]) -> Vec<Row> {
    let mut rows: Vec<Row> = locked
        .iter()
        .map(|m| {
            let spec = wanted.iter().find(|w| w.key == m.key);
            let mut row = Row::locked_mod(m, spec);
            if spec.is_none() {
                let not_asked = "not added: another needs it, or it goes with the next update";
                row.note = Some(match row.note.take() {
                    Some(note) => format!("{note}; {not_asked}"),
                    None => not_asked.to_owned(),
                });
            }
            row
        })
        .collect();
    let not_yet = wanted.iter().filter(|w| !locked.iter().any(|m| m.key == w.key));
    rows.extend(not_yet.map(Row::wanted));
    rows
}

fn content(wanted: &[ModSpec], locked: &[LockedContent]) -> Vec<Row> {
    let mut rows: Vec<Row> = locked
        .iter()
        .map(|c| {
            let spec = wanted.iter().find(|w| w.key == c.key);
            let mut row = Row::locked_content(c, spec);
            if spec.is_none() {
                let goes = "goes with the next update";
                row.note = Some(match row.note.take() {
                    Some(note) => format!("{note}; {goes}"),
                    None => goes.to_owned(),
                });
            }
            row
        })
        .collect();
    let not_yet = wanted.iter().filter(|w| !locked.iter().any(|c| c.key == w.key));
    rows.extend(not_yet.map(Row::wanted));
    rows
}

/// A heading with how many there are, and a row each, in columns.
fn section(text: &mut String, heading: &str, rows: &[Row]) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(text, "\n{heading} ({}):", rows.len());
    let width = |f: fn(&Row) -> &str| rows.iter().map(|r| f(r).chars().count()).max();
    let name = width(|r| &r.name).unwrap_or(0);
    let version = width(|r| &r.version).unwrap_or(0);
    let key = width(|r| &r.key).unwrap_or(0);
    for row in rows {
        // A column that no row has anything in isn't there.
        let mut line = format!("  {:name$}", row.name);
        for (cell, width) in [(&row.version, version), (&row.key, key)] {
            if width > 0 {
                let _ = write!(line, "  {cell:width$}");
            }
        }
        if let Some(note) = &row.note {
            let _ = write!(line, "  {note}");
        }
        let _ = writeln!(text, "{}", line.trim_end());
    }
}

#[cfg(test)]
mod tests {
    use sunset_types::{
        BackupSpec, Droppable, GameSpec, GameVersionId, JavaSpec, Loader, LoaderSpec, LockedGame,
        LockedLoader, Reason, UpdateSpec,
    };

    use super::*;

    fn spec() -> Spec {
        Spec {
            name: "My World".into(),
            account: None,
            game: GameSpec {
                runtime: "java".into(),
                side: Side::Client,
                policy: GamePolicy::LatestRelease,
                version: None,
                april_fools: false,
                standalone: false,
            },
            loader: Some(LoaderSpec {
                kind: Loader::Fabric,
                policy: LoaderPolicy::Latest,
                version: None,
            }),
            pack: None,
            mods: Vec::new(),
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
            java: JavaSpec::default(),
            updates: UpdateSpec::default(),
            backups: BackupSpec::default(),
        }
    }

    fn locked(key: &str, file: &str, status: Status) -> LockedMod {
        LockedMod {
            key: key.parse().unwrap(),
            mod_id: None,
            group: Group::User,
            version_id: Some("v".into()),
            version_number: Some("1.0".into()),
            file: None,
            file_name: Some(file.parse().unwrap()),
            droppable: true,
            status,
            reason: None,
            shadowed_by: None,
        }
    }

    #[test]
    fn what_isnt_installed_says_so() {
        let mut spec = spec();
        spec.mods.push(ModSpec::new("modrinth:AANobbMI".parse().unwrap()));
        let text = shown("my-world", Path::new("/i/my-world"), &spec, None);
        assert!(text.starts_with("My World (my-world)\n  In /i/my-world\n"), "{text}");
        assert!(text.contains("Minecraft, not installed yet, following the latest release."));
        assert!(text.contains("Fabric, not installed yet, following the latest."));
        assert!(text.contains("Mods (1):\n  modrinth:AANobbMI  not installed yet\n"), "{text}");
        assert!(text.ends_with("`sunset update my-world` installs it, or its first launch does."));
    }

    #[test]
    fn what_is_installed_goes_by_its_file() {
        let mut spec = spec();
        let mut pinned = ModSpec::new("modrinth:AANobbMI".parse().unwrap());
        pinned.policy = VersionPolicy::Exact;
        pinned.version = Some("v".into());
        pinned.droppable = Droppable::Yes;
        spec.mods.push(pinned);
        spec.mods.push(ModSpec::new("modrinth:gvQqBUqZ".parse().unwrap()));
        let mut lock = Lock::new(LockedGame {
            version: GameVersionId::from("26.3"),
            data_version: None,
            held: true,
        });
        lock.loader = Some(LockedLoader { kind: Loader::Fabric, version: "0.20.1".into() });
        lock.mods.push(locked("modrinth:AANobbMI", "sodium.jar", Status::Active));
        let mut suspended = locked("modrinth:gvQqBUqZ", "lithium.jar", Status::Suspended);
        suspended.reason = Some(Reason::NoVersionFor("26.3".into()));
        lock.mods.push(suspended);
        lock.mods.push(locked("modrinth:P7dR8mSH", "fabric-api.jar", Status::Active));
        let text = shown("my-world", Path::new("/i/my-world"), &spec, Some(&lock));
        assert!(text.contains("  Minecraft 26.3, following the latest release.\n"), "{text}");
        assert!(text.contains("  Fabric 0.20.1, following the latest.\n"));
        assert!(text.contains("  Held by a rollback: `sunset resume my-world` lets it update."));
        assert!(text.contains("Mods (3):\n"));
        assert!(
            text.contains(
                "  sodium.jar      1.0  modrinth:AANobbMI  pinned to v; marked droppable\n"
            )
        );
        assert!(text.contains(
            "  lithium.jar     1.0  modrinth:gvQqBUqZ  suspended: no version for Minecraft 26.3\n"
        ));
        assert!(text.ends_with(
            "  fabric-api.jar  1.0  modrinth:P7dR8mSH  not added: another needs it, or it goes \
             with the next update"
        ));
    }

    #[test]
    fn a_vanilla_instance_has_no_loader_line() {
        let mut spec = spec();
        spec.loader = None;
        let text = shown("x", Path::new("/x"), &spec, None);
        assert!(!text.contains("Fabric"), "{text}");
        assert!(text.contains("It has no mods or packs. `sunset add x <project>` adds them."));
    }
}
