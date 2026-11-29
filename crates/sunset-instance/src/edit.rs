// SPDX-License-Identifier: GPL-2.0-or-later
//! Changing `instance.toml` without touching what the user wrote around it.

use sunset_types::Spec;
use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike};

use crate::Error;

/// A spec as a whole new file.
pub fn render(spec: &Spec) -> Result<String, Error> {
    let text = toml::to_string(spec)?;
    read(&text)?;
    Ok(text)
}

/// `text`, which reads as `old`, changed to read as `new`. What is the same in
/// both stays as it's written, comments included.
pub fn edit(text: &str, old: &Spec, new: &Spec) -> Result<String, Error> {
    let rendered = render(new)?;
    // Comments aren't worth writing something else than was asked for, if the
    // file is laid out in a way this doesn't know.
    let edited = try_edit(text, old, &rendered).filter(|edited| reads_the_same(edited, &rendered));
    Ok(edited.unwrap_or(rendered))
}

fn try_edit(text: &str, old: &Spec, rendered: &str) -> Option<String> {
    let mut doc: DocumentMut = text.parse().ok()?;
    let old: DocumentMut = toml::to_string(old).ok()?.parse().ok()?;
    let new: DocumentMut = rendered.parse().ok()?;
    apply(doc.as_table_mut(), old.as_table(), new.as_table(), true);
    Some(doc.to_string())
}

fn reads_the_same(a: &str, b: &str) -> bool {
    matches!((read(a), read(b)), (Ok(a), Ok(b)) if a == b)
}

fn read(text: &str) -> Result<Spec, Error> {
    toml::from_str(text).map_err(|e| Error::Invalid(Box::new(e)))
}

/// Makes the changes between `old` and `new` in `target`. Comparing those two
/// rather than `target` leaves defaults alone that the user spelled out.
fn apply(target: &mut dyn TableLike, old: &dyn TableLike, new: &dyn TableLike, top: bool) {
    for (key, _) in old.iter().filter(|(key, _)| !new.contains_key(key)) {
        target.remove(key);
    }
    for (key, new) in new.iter() {
        let old = old.get(key);
        if old.is_some_and(|old| same(old, new)) {
            continue;
        }
        if let (
            Some(Item::ArrayOfTables(doc)),
            Some(Item::ArrayOfTables(old)),
            Item::ArrayOfTables(new),
        ) = (target.get_mut(key), old, new)
        {
            apply_list(doc, old, new);
            continue;
        }
        if let (Some(doc), Some(old), Some(new)) = (
            target.get_mut(key).and_then(Item::as_table_like_mut),
            old.and_then(Item::as_table_like),
            new.as_table_like(),
        ) {
            let keys = |t: &dyn TableLike| t.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>();
            let before = keys(doc);
            apply(doc, old, new, false);
            let changed = keys(doc) != before;
            if changed && let Some(table) = target.get_mut(key).and_then(Item::as_inline_table_mut)
            {
                tidy(table);
            }
            continue;
        }
        let mut new = new.clone();
        match &mut new {
            Item::Table(t) if top => unplace(t),
            Item::ArrayOfTables(list) if top => list.iter_mut().for_each(unplace),
            // Anything deeper reads better on one line.
            _ => new.make_value(),
        }
        match target.get_mut(key) {
            Some(was) => {
                let decor = was.as_value().map(|v| v.decor().clone());
                if decor.is_some() {
                    // It stays where values are.
                    new.make_value();
                }
                if let (Some(decor), Some(value)) = (decor, new.as_value_mut()) {
                    *value.decor_mut() = decor;
                }
                *was = new;
            }
            None => {
                target.insert(key, new);
            }
        }
    }
}

/// Spaces out a table whose keys came or went. One on several lines is left as
/// it is, since it can have comments.
fn tidy(table: &mut InlineTable) {
    let decor = table.decor().clone();
    if !table.to_string().trim().contains('\n') {
        table.fmt();
    }
    *table.decor_mut() = decor;
}

/// The entries of `doc` are those of `old`, in the same order.
fn apply_list(doc: &mut ArrayOfTables, old: &ArrayOfTables, new: &ArrayOfTables) {
    let was: Vec<Table> = doc.iter().cloned().collect();
    let found: Vec<Option<usize>> = new
        .iter()
        .map(|n| old.iter().position(|o| identity(o) == identity(n)).filter(|&i| i < was.len()))
        .collect();
    // Tables are written in the order of their positions, so those that are
    // kept share theirs out again in the new order.
    let mut places: Vec<_> = found.iter().flatten().map(|&i| was[i].position()).collect();
    places.sort();
    let mut places = places.into_iter();
    doc.clear();
    for (new, found) in new.iter().zip(found) {
        let table = match found {
            Some(i) => {
                let mut table = was[i].clone();
                if let Some(old) = old.get(i) {
                    apply(&mut table, old, new, false);
                }
                table.set_position(places.next().flatten());
                table
            }
            // After the one before it.
            None => {
                let mut table = new.clone();
                unplace(&mut table);
                table
            }
        };
        doc.push(table);
    }
}

/// What tells the mods of a list apart, and can't be changed.
fn identity(table: &Table) -> [Option<&str>; 3] {
    ["source", "project", "file"].map(|key| table.get(key).and_then(Item::as_str))
}

/// It comes from another document, so its position means nothing in this one.
fn unplace(table: &mut Table) {
    table.set_position(None);
}

/// Whether two items say the same, however they're laid out.
fn same(a: &Item, b: &Item) -> bool {
    match (a, b) {
        (Item::ArrayOfTables(a), Item::ArrayOfTables(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same_tables(a, b))
        }
        _ => match (a.as_table_like(), b.as_table_like()) {
            (Some(a), Some(b)) => same_tables(a, b),
            _ => {
                let text =
                    |item: &Item| Some(item.as_value()?.clone().decorated("", "").to_string());
                text(a).is_some() && text(a) == text(b)
            }
        },
    }
}

fn same_tables(a: &dyn TableLike, b: &dyn TableLike) -> bool {
    a.len() == b.len() && a.iter().all(|(key, a)| b.get(key).is_some_and(|b| same(a, b)))
}

#[cfg(test)]
mod tests {
    use sunset_types::*;

    use super::*;

    const FILE: &str = r#"# My instance
format = 1
name = "Vanilla+" # the name

[game]
policy = "latest-release"
april-fools = false # no thanks

[pack]
source = "modrinth"
project = "abc123"
policy = { pack = "3.x", channel = "release" } # not 4
# off, they're ugly
disabled = [
    "a",
    "b",
]

# Performance
[[mod]]
source = "modrinth"
project = "sodium"
droppable = "auto"

# Looks
[[mod]]
source = "modrinth"
project = "iris"
enabled = false   # for now

[[resource-pack]]
source = "curseforge"
project = "1234"

[backups]
keep = 5
# The end
"#;

    fn key(id: &str) -> ModKey {
        ModKey::Modrinth(id.to_owned())
    }

    /// The lines that only `a` has, sorted, without empty ones.
    fn only_in(a: &str, b: &str) -> String {
        let mut b: Vec<&str> = b.lines().collect();
        let mut only = Vec::new();
        for line in a.lines().filter(|l| !l.is_empty()) {
            match b.iter().position(|l| *l == line) {
                Some(i) => drop(b.remove(i)),
                None => only.push(line),
            }
        }
        only.sort();
        only.join("\n")
    }

    /// Edits [`FILE`], and checks that it reads as it should and that only
    /// these lines differ.
    #[track_caller]
    fn check(change: impl FnOnce(&mut Spec), removed: &str, added: &str) -> String {
        let old = read(FILE).unwrap();
        let mut new = old.clone();
        change(&mut new);
        let text = edit(FILE, &old, &new).unwrap();
        assert_eq!(read(&text).unwrap(), new, "{text}");
        assert_eq!(only_in(FILE, &text), only_in(removed, ""), "{text}");
        assert_eq!(only_in(&text, FILE), only_in(added, ""), "{text}");
        text
    }

    #[track_caller]
    fn assert_order(text: &str, parts: &[&str]) {
        let at: Vec<usize> = parts.iter().map(|p| text.find(p).unwrap()).collect();
        assert!(at.is_sorted(), "{text}");
    }

    #[test]
    fn nothing_changed() {
        assert_eq!(check(|_| {}, "", ""), FILE);
    }

    #[test]
    fn values_keep_the_comments_around_them() {
        check(
            |s| s.name = "New".into(),
            r#"name = "Vanilla+" # the name"#,
            r#"name = "New" # the name"#,
        );
        check(
            |s| s.game.policy = GamePolicy::LatestSnapshot,
            r#"policy = "latest-release""#,
            r#"policy = "latest-snapshot""#,
        );
        // A default that was spelled out.
        check(
            |s| s.game.april_fools = true,
            "april-fools = false # no thanks",
            "april-fools = true # no thanks",
        );
        check(|s| s.backups.keep = Some(9), "keep = 5", "keep = 9");
    }

    #[test]
    fn values_come_and_go() {
        check(
            |s| {
                s.game.policy = GamePolicy::Exact;
                s.game.version = Some("26.1".into());
            },
            r#"policy = "latest-release""#,
            "policy = \"exact\"\nversion = \"26.1\"",
        );
        check(|s| s.mods[1].enabled = true, "enabled = false   # for now", "");
        let text = check(|s| s.mods[0].enabled = false, "", "enabled = false");
        assert_order(&text, &["sodium", "enabled = false\n", "# Looks", "iris"]);
    }

    #[test]
    fn inline_tables_stay_inline() {
        check(
            |s| s.pack.as_mut().unwrap().policy.channel = Channel::Beta,
            r#"policy = { pack = "3.x", channel = "release" } # not 4"#,
            r#"policy = { pack = "3.x", channel = "beta" } # not 4"#,
        );
        check(
            |s| s.pack.as_mut().unwrap().policy.mc = GameAxis::Any,
            r#"policy = { pack = "3.x", channel = "release" } # not 4"#,
            r#"policy = { pack = "3.x", channel = "release", mc = "latest" } # not 4"#,
        );
    }

    #[test]
    fn a_value_can_become_a_table_and_back() {
        let set = |text: &str, policy: &PackPolicy| {
            let old = read(text).unwrap();
            let mut new = old.clone();
            new.pack.as_mut().unwrap().policy = policy.clone();
            let text = edit(text, &old, &new).unwrap();
            assert_eq!(read(&text).unwrap(), new, "{text}");
            text
        };
        let table = read(FILE).unwrap().pack.unwrap().policy;
        let word = set(FILE, &PackPolicy::EXACT);
        assert!(word.contains(r#"policy = "exact" # not 4"#), "{word}");
        let back = set(&word, &table);
        assert_eq!(
            only_in(&back, FILE),
            r#"policy = { pack = "3.x", mc = "exact", channel = "release" } # not 4"#
        );
    }

    #[test]
    fn mods_come_and_go() {
        let lithium = "[[mod]]\nsource = \"modrinth\"\nproject = \"lithium\"";
        let text = check(|s| s.mods.push(ModSpec::new(key("lithium"))), "", lithium);
        // With the others, not at the end.
        assert_order(&text, &["sodium", "iris", "lithium", "[[resource-pack]]"]);
        let text = check(|s| s.mods.insert(0, ModSpec::new(key("lithium"))), "", lithium);
        assert_order(&text, &["[pack]", "lithium", "sodium", "iris"]);
        check(
            |s| drop(s.mods.remove(1)),
            "# Looks\n[[mod]]\nsource = \"modrinth\"\nproject = \"iris\"\nenabled = false   # for now",
            "",
        );
        let text = check(|s| s.mods.reverse(), "", "");
        assert_order(&text, &["# Looks", "iris", "# Performance", "sodium", "[[resource-pack]]"]);
    }

    #[test]
    fn sections_come_and_go() {
        check(
            |s| s.shader_packs.push(ModSpec::new(key("shader"))),
            "",
            "[[shader-pack]]\nsource = \"modrinth\"\nproject = \"shader\"",
        );
        let loader =
            LoaderSpec { kind: Loader::Fabric, policy: LoaderPolicy::Latest, version: None };
        let text = check(
            |s| s.loader = Some(loader),
            "",
            "[loader]\nkind = \"fabric\"\npolicy = \"latest\"",
        );
        assert!(text.ends_with("# The end\n"), "{text}");
        check(|s| s.backups.keep = None, "[backups]\nkeep = 5", "");
        let text = check(
            |s| s.pack = None,
            FILE[FILE.find("[pack]").unwrap()..FILE.find("\n# Performance").unwrap()].trim_end(),
            "",
        );
        assert!(!text.contains("[pack]"));
    }

    /// However it's laid out, what was asked for is what is written.
    #[test]
    fn other_layouts() {
        let game = "[game]\npolicy = \"latest-release\"\n";
        let list = "[[mod]]\nsource = \"modrinth\"\nproject = ";
        let start = "format = 1\nname = \"a\"\n";
        for file in [
            format!(
                "{start}game.policy = \"latest-release\"\nmod = [{{ source = \"modrinth\", project = \"x\" }}]\n"
            ),
            format!("{start}game = {{ policy = \"latest-release\" }}\n"),
            format!("{start}{game}{list}\"x\"\n").replace('\n', "\r\n"),
            // Mods apart from each other.
            format!("{start}{list}\"x\"\n{game}{list}\"y\"\n"),
        ] {
            let old = read(&file).unwrap();
            let mut new = old.clone();
            new.game.policy = GamePolicy::Exact;
            new.game.version = Some("26.1".into());
            new.mods.insert(0, ModSpec::new(key("z")));
            new.mods.truncate(2);
            new.backups.keep = Some(1);
            let text = edit(&file, &old, &new).unwrap();
            assert_eq!(read(&text).unwrap(), new, "{text}");
        }
    }

    #[test]
    fn nonsense_is_refused() {
        let old = read(FILE).unwrap();
        let mut new = old.clone();
        new.game.policy = GamePolicy::Exact;
        let e = edit(FILE, &old, &new).unwrap_err();
        assert!(e.to_string().contains("needs game.version"), "{e}");
    }
}
