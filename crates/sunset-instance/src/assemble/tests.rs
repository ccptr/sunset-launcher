// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::OpenOptions;
use std::io::{Cursor, Write};
use std::time::{Duration, SystemTime};

use sunset_types::{Group, LockedGame};
use zip::write::{SimpleFileOptions, ZipWriter};

use super::*;
use crate::{Instance, Instances};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Test {
    dir: Dir,
    store: Store,
    instance: Instance,
    claim: Claim,
}

/// A mod's jar. `n` tells apart jars of the same mod.
fn jar(id: &str, n: u32) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", SimpleFileOptions::default()).unwrap();
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"{n}.0"}}"#);
    zip.write_all(json.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

fn modrinth(id: &str) -> ModKey {
    ModKey::Modrinth(id.into())
}

impl Test {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sunset-asm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let dir = Dir(dir);
        let spec = toml::from_str(
            "format = 1\nname = \"Test\"\n[game]\npolicy = \"latest-release\"\n\
             [[mod]]\nsource = \"modrinth\"\nproject = \"sodium\"\n",
        );
        let store = Store::open(&dir.0).unwrap();
        let instance = Instances::open(&dir.0).unwrap().create(&spec.unwrap()).unwrap();
        let claim = instance.claim(&store).unwrap();
        Self { dir, store, instance, claim }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.instance.game().join(path)
    }

    /// Puts a file there, as the user would.
    fn put(&self, path: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Not into what is there, as most programs replace a file.
        let _ = fs::remove_file(&path);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn stored(&self, bytes: &[u8]) -> FileHash {
        let path = self.dir.0.join("download");
        fs::write(&path, bytes).unwrap();
        self.store.import(&path).unwrap()
    }

    /// An active mod whose jar is in the store.
    fn locked(&self, id: &str, n: u32, name: &str) -> LockedMod {
        LockedMod {
            key: modrinth(id),
            mod_id: Some(id.into()),
            group: Group::User,
            version_id: None,
            version_number: None,
            file: Some(self.stored(&jar(id, n))),
            file_name: Some(name.parse().unwrap()),
            droppable: true,
            status: Status::Active,
            reason: None,
            shadowed_by: None,
        }
    }

    fn commit(&self, mods: Vec<LockedMod>) {
        let game = LockedGame { version: "26.1".into(), data_version: None, held: false };
        self.claim.commit(&self.store, Lock { mods, ..Lock::new(game) }).unwrap();
    }

    fn import(&self) -> Import {
        self.claim.import(&self.store).unwrap()
    }

    fn assemble(&self) -> Assembled {
        self.claim.assemble(&self.store).unwrap()
    }

    fn files(&self, folder: &str) -> Vec<String> {
        let list = list(&self.path(folder)).unwrap();
        list.into_iter().map(|(name, _)| name.into_string().unwrap()).collect()
    }

    #[track_caller]
    fn assert_mods(&self, names: &[&str]) {
        assert_eq!(self.files("mods"), names);
    }

    fn local(&self) -> Vec<ModSpec> {
        let mods = self.instance.spec().unwrap().mods;
        mods.into_iter().filter(|m| matches!(m.key, ModKey::Local(_))).collect()
    }
}

fn local(bytes: &[u8], dir: &Test) -> ModKey {
    ModKey::Local(Box::new(dir.stored(bytes)))
}

#[test]
fn mods_come_and_go() {
    let t = Test::new("come");
    assert_eq!(t.assemble(), Assembled::default());
    let (a, b) = (t.locked("a", 1, "a.jar"), t.locked("b", 1, "b.jar"));
    let off = LockedMod { status: Status::Suspended, ..t.locked("c", 1, "c.jar") };
    t.commit(vec![a.clone(), b.clone(), off]);
    assert_eq!(t.assemble().placed, [t.path("mods/a.jar"), t.path("mods/b.jar")]);
    t.assert_mods(&["a.jar", "b.jar"]);
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("a", 1));
    // One that was deleted comes back, and none is the user's.
    fs::remove_file(t.path("mods/b.jar")).unwrap();
    assert!(t.import().added.is_empty());
    t.assemble();
    t.assert_mods(&["a.jar", "b.jar"]);
    // An update under the same name.
    t.commit(vec![t.locked("a", 2, "a.jar")]);
    t.assemble();
    t.assert_mods(&["a.jar"]);
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("a", 2));
    t.commit(vec![]);
    t.assemble();
    t.assert_mods(&[]);
}

#[test]
fn nothing_changes_if_a_file_is_bad() {
    let t = Test::new("bad");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    let (b, c) = (t.locked("b", 1, "b.jar"), t.locked("c", 1, "c.jar"));
    fs::remove_file(t.store.path(&b.file.unwrap())).unwrap();
    fs::write(t.store.path(&c.file.unwrap()), "x").unwrap();
    t.commit(vec![b, c]);
    let Err(Error::BadFiles(bad)) = t.claim.assemble(&t.store) else { panic!() };
    let bad: Vec<_> = bad.into_iter().map(|b| (b.key, b.health)).collect();
    assert_eq!(bad, [(modrinth("b"), Health::Missing), (modrinth("c"), Health::Damaged)]);
    t.assert_mods(&["a.jar"]);

    t.commit(vec![LockedMod { file: None, ..t.locked("a", 1, "a.jar") }]);
    assert!(matches!(t.claim.assemble(&t.store), Err(Error::NoFile(_))));
}

#[test]
fn the_users_jars_are_imported() {
    let t = Test::new("import");
    let mine = jar("mine", 1);
    let path = t.put("mods/My Mod.jar", &mine);
    let import = t.import();
    let key = local(&mine, &t);
    let added = ImportedJar {
        path,
        key: key.clone(),
        mod_id: "mine".into(),
        already: None,
        replaces: None,
    };
    assert_eq!(import.added, [added]);
    assert_eq!(t.local()[0].file_name, Some("My Mod.jar".parse().unwrap()));
    // Only once.
    assert!(t.import().added.is_empty());
    assert_eq!(t.local().len(), 1);
    // It stays and is loaded until the lock has it.
    assert_eq!(t.assemble(), Assembled::default());
    t.assert_mods(&["My Mod.jar"]);
    let locked = LockedMod { key, ..t.locked("mine", 1, "My Mod.jar") };
    t.commit(vec![locked.clone()]);
    assert_eq!(t.assemble().removed, [t.path("mods/My Mod.jar")]);
    t.assert_mods(&["My Mod.jar"]);
    // It's like any other now.
    t.commit(vec![LockedMod { status: Status::Suspended, ..locked }]);
    assert_eq!(t.assemble(), Assembled::default());
    t.assert_mods(&[]);
}

#[test]
fn the_same_jar_twice_is_one_mod() {
    let t = Test::new("twice");
    t.put("mods/a.jar", &jar("mine", 1));
    t.put("mods/b.jar", &jar("mine", 1));
    assert_eq!(t.import().added.len(), 1);
    assert_eq!(t.local().len(), 1);
}

#[test]
fn a_jar_the_lock_has_is_not_imported() {
    let t = Test::new("known");
    let a = LockedMod { status: Status::Suspended, ..t.locked("a", 1, "a.jar") };
    // It can be where the store gets it back from.
    fs::remove_file(t.store.path(&a.file.unwrap())).unwrap();
    t.commit(vec![a.clone()]);
    t.put("mods/other.jar", &jar("a", 1));
    assert!(t.import().added.is_empty());
    assert!(t.store.contains(&a.file.unwrap()));
    assert_eq!(t.assemble().removed, [t.path("mods/other.jar")]);
    t.assert_mods(&[]);
}

#[test]
fn what_isnt_a_mod_is_left_alone() {
    let t = Test::new("alone");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.put("mods/broken.jar", b"not a zip");
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("x", SimpleFileOptions::default()).unwrap();
    t.put("mods/other.jar", &zip.finish().unwrap().into_inner());
    t.put("mods/off.jar.disabled", &jar("off", 1));
    t.put("mods/.hidden.jar", &jar("hidden", 1));
    t.put("mods/folder/in.jar", &jar("in", 1));
    t.put("mods/folder.jar/in.jar", &jar("in", 1));
    let before = t.files("mods");
    let import = t.import();
    assert!(import.added.is_empty());
    let why: Vec<_> = import.skipped.iter().map(|s| &s.why).collect();
    assert!(matches!(why[..], [WhySkipped::Unreadable(_), WhySkipped::NoMetadata]), "{why:?}");
    let placed = vec![t.path("mods/a.jar")];
    assert_eq!(t.assemble(), Assembled { placed, ..Assembled::default() });
    let mut after = t.files("mods");
    after.retain(|n| n != "a.jar");
    assert_eq!(after, before);
}

#[cfg(unix)]
#[test]
fn links_are_left_alone() {
    let t = Test::new("links");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    let target = t.dir.0.join("dev.jar");
    fs::write(&target, jar("dev", 1)).unwrap();
    fs::create_dir_all(t.path("mods")).unwrap();
    std::os::unix::fs::symlink(&target, t.path("mods/a.jar")).unwrap();
    assert!(t.import().added.is_empty());
    t.assemble();
    assert!(fs::symlink_metadata(t.path("mods/a.jar")).unwrap().is_symlink());
    assert_eq!(fs::read(&target).unwrap(), jar("dev", 1));
    assert_eq!(t.files("mods").len(), 2);
}

/// A mod the instance has, in another version. The tracked one wins.
#[test]
fn the_tracked_mod_wins() {
    let t = Test::new("wins");
    let sodium = t.locked("sodium", 1, "sodium.jar");
    t.commit(vec![sodium.clone()]);
    t.assemble();
    // A mod that updates itself, by replacing its jar.
    t.put("mods/sodium.jar", &jar("sodium", 2));
    let import = t.import();
    assert_eq!(import.added[0].already, Some(modrinth("sodium")));
    // Whether or not it's resolved before the launch (a held instance isn't).
    assert_eq!(t.assemble().removed, [t.path("mods/sodium.jar")]);
    t.assert_mods(&["sodium.jar"]);
    assert_eq!(fs::read(t.path("mods/sodium.jar")).unwrap(), jar("sodium", 1));
    assert!(t.store.contains(&t.stored(&jar("sodium", 2))));
    // Nor does it come again.
    assert!(t.import().added.is_empty());
    assert_eq!(t.local().len(), 1);
}

/// Before it's imported, nothing else has it.
#[test]
fn what_isnt_imported_is_not_removed() {
    let t = Test::new("not-imported");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    t.put("mods/a.jar", &jar("a", 2));
    t.assemble();
    let files = t.files("mods");
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("a", 2));
}

/// Writes to the file itself, rather than replacing it.
fn overwrite(path: &Path, bytes: &[u8]) {
    let mut file = OpenOptions::new().write(true).truncate(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn set_modified(path: &Path, time: SystemTime) {
    OpenOptions::new().write(true).open(path).unwrap().set_modified(time).unwrap();
}

/// Makes it look as if it was last written to a while ago.
fn age(path: &Path) {
    set_modified(path, SystemTime::now() - Duration::from_secs(10));
}

/// The store has its own copy, so there is nothing to download again.
#[test]
fn written_to_in_place() {
    let t = Test::new("in-place");
    let a = t.locked("sodium", 1, "a.jar");
    t.commit(vec![a.clone()]);
    t.assemble();
    overwrite(&t.path("mods/a.jar"), &jar("sodium", 2));
    assert_eq!(t.store.check(&a.file.unwrap()).unwrap(), Health::Good);
    assert_eq!(t.import().added[0].already, Some(modrinth("sodium")));
    assert_eq!(t.assemble().removed, [t.path("mods/a.jar")]);
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("sodium", 1));
}

impl Test {
    /// Imports a jar of "mine", and has the launcher place it as `mine.jar`.
    fn placed_local(&self, n: u32) -> LockedMod {
        self.put("mods/mine.jar", &jar("mine", n));
        self.import();
        let mine = self.locked_local("mine", n);
        self.commit(vec![mine.clone()]);
        self.assemble();
        self.assert_mods(&["mine.jar"]);
        mine
    }

    fn locked_local(&self, id: &str, n: u32) -> LockedMod {
        let key = local(&jar(id, n), self);
        LockedMod { key, ..self.locked(id, n, &format!("{id}.jar")) }
    }

    #[track_caller]
    fn assert_local(&self, jars: &[(&str, u32)]) {
        let keys: Vec<_> = self.local().into_iter().map(|m| m.key).collect();
        let expected: Vec<_> = jars.iter().map(|(id, n)| local(&jar(id, *n), self)).collect();
        assert_eq!(keys, expected);
    }

    #[track_caller]
    fn assert_mine(&self, n: u32) {
        self.assert_mods(&["mine.jar"]);
        assert_eq!(fs::read(self.path("mods/mine.jar")).unwrap(), jar("mine", n));
    }
}

/// Whether written to in place or replaced, and whether or not it's resolved.
#[test]
fn a_changed_local_jar_is_used_from_then_on() {
    for in_place in [true, false] {
        let t = Test::new(&format!("changed-{in_place}"));
        let change = |n| match in_place {
            true => overwrite(&t.path("mods/mine.jar"), &jar("mine", n)),
            false => drop(t.put("mods/mine.jar", &jar("mine", n))),
        };
        let one = t.placed_local(1);
        t.claim.edit(|s| s.mods[1].droppable = sunset_types::Droppable::Yes).unwrap();
        change(2);
        let added = t.import().added;
        assert_eq!((&added[0].replaces, &added[0].already), (&Some(one.key), &None));
        t.assert_local(&[("mine", 2)]);
        // Not resolved, as in a held instance. However often it's launched.
        for _ in 0..3 {
            assert_eq!(t.assemble(), Assembled::default());
            t.assert_mine(2);
            assert!(t.import().added.is_empty());
            t.assert_local(&[("mine", 2)]);
        }
        // Nor do they pile up.
        change(3);
        let added = t.import().added;
        assert_eq!(added[0].replaces, Some(local(&jar("mine", 2), &t)));
        assert_eq!(added[0].already, None);
        t.assert_local(&[("mine", 3)]);
        assert_eq!(t.local()[0].droppable, sunset_types::Droppable::Yes);
        assert_eq!(t.local()[0].file_name, Some("mine.jar".parse().unwrap()));
        t.assemble();
        t.assert_mine(3);
        // Resolved.
        let three = t.locked_local("mine", 3);
        t.commit(vec![three.clone()]);
        t.assemble();
        t.assert_mine(3);
        assert!(t.import().added.is_empty());
        t.commit(vec![LockedMod { status: Status::Suspended, ..three }]);
        assert_eq!(t.assemble(), Assembled::default());
        t.assert_mods(&[]);
    }
}

#[test]
fn a_rollback_gets_the_local_jar_from_before() {
    let t = Test::new("rollback");
    t.placed_local(1);
    overwrite(&t.path("mods/mine.jar"), &jar("mine", 2));
    t.import();
    t.commit(vec![t.locked_local("mine", 2)]);
    t.assemble();
    t.assert_mine(2);
    t.claim.rollback(&t.store).unwrap();
    for _ in 0..2 {
        assert!(t.import().added.is_empty());
        t.assemble();
        t.assert_mine(1);
    }
    t.assert_local(&[("mine", 2)]);
}

#[test]
fn a_local_jar_that_becomes_another_mod_is_not_replaced() {
    let t = Test::new("another");
    t.placed_local(1);
    t.put("mods/mine.jar", &jar("other", 1));
    assert_eq!(t.import().added[0].replaces, None);
    t.assert_local(&[("mine", 1), ("other", 1)]);
    t.assemble();
    let files = t.files("mods");
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(fs::read(t.path("mods/mine.jar")).unwrap(), jar("other", 1));
}

#[test]
fn a_local_jar_changed_before_it_was_placed() {
    let t = Test::new("unplaced");
    t.put("mods/mine.jar", &jar("mine", 1));
    t.import();
    t.put("mods/mine.jar", &jar("mine", 2));
    assert_eq!(t.import().added[0].replaces, Some(local(&jar("mine", 1), &t)));
    t.assert_local(&[("mine", 2)]);
    // One with another name is another jar.
    t.put("mods/second.jar", &jar("mine", 3));
    assert_eq!(t.import().added[0].replaces, None);
    t.assert_local(&[("mine", 2), ("mine", 3)]);
    // And so is another mod, or what is put there while it's turned off.
    t.put("mods/mine.jar", &jar("other", 1));
    assert_eq!(t.import().added[0].replaces, None);
    t.claim.edit(|s| s.mods.iter_mut().for_each(|m| m.enabled = false)).unwrap();
    t.put("mods/mine.jar", &jar("mine", 4));
    assert_eq!(t.import().added[0].replaces, None);
}

/// The user has both, and the one that was shadowed is put where the other was.
#[test]
fn a_local_jar_changed_to_one_the_spec_has() {
    let t = Test::new("swap");
    let one = t.placed_local(1);
    t.put("mods/second.jar", &jar("mine", 2));
    assert_eq!(t.import().added[0].already, Some(one.key.clone()));
    t.assemble();
    t.assert_local(&[("mine", 1), ("mine", 2)]);
    let two = LockedMod { status: Status::Shadowed, ..t.locked_local("mine", 2) };
    t.commit(vec![one.clone(), two]);
    overwrite(&t.path("mods/mine.jar"), &jar("mine", 2));
    assert_eq!(t.import().added[0].replaces, Some(one.key));
    t.assert_local(&[("mine", 2)]);
    assert!(t.import().added.is_empty());
    t.assert_local(&[("mine", 2)]);
}

/// There is another of the mod, which the user turned off.
#[test]
fn a_changed_local_jar_is_not_one_that_is_off() {
    let t = Test::new("off");
    t.put("mods/off.jar", &jar("mine", 7));
    t.import();
    fs::remove_file(t.path("mods/off.jar")).unwrap();
    t.placed_local(1);
    t.claim.edit(|s| s.mods[1].enabled = false).unwrap();
    for n in [2, 3] {
        overwrite(&t.path("mods/mine.jar"), &jar("mine", n));
        assert!(t.import().added[0].replaces.is_some());
        t.assert_local(&[("mine", 7), ("mine", n)]);
        t.assemble();
        t.assert_mine(n);
    }
}

/// Or both would be loaded.
#[test]
fn another_jar_of_a_changed_local_mod() {
    let t = Test::new("third");
    t.placed_local(1);
    overwrite(&t.path("mods/mine.jar"), &jar("mine", 2));
    t.put("mods/third.jar", &jar("mine", 3));
    t.import();
    t.assert_local(&[("mine", 2), ("mine", 3)]);
    assert_eq!(t.assemble().removed, [t.path("mods/third.jar")]);
    t.assert_mine(2);
}

/// Two jars could be what a mod was changed to: one is where it was placed, and
/// the other has the name the spec has for it.
#[test]
fn a_local_mod_is_replaced_once() {
    let t = Test::new("once");
    t.put("mods/mine.jar", &jar("mine", 1));
    t.import();
    let one = t.locked_local("mine", 1);
    t.put("mods/mine.jar", b"not a mod");
    t.commit(vec![one.clone()]);
    t.assemble();
    let name = format!("mods/mine-{}.jar", &one.file.unwrap().to_hex()[..8]);
    overwrite(&t.path(&name), &jar("mine", 2));
    t.put("mods/mine.jar", &jar("mine", 3));
    let added = t.import().added;
    let replaces: Vec<_> = added.into_iter().map(|a| a.replaces).collect();
    assert_eq!(replaces, [Some(one.key), None]);
    t.assert_local(&[("mine", 2), ("mine", 3)]);
}

/// The name the spec has for it was taken.
#[test]
fn a_local_jar_under_another_name() {
    let t = Test::new("suffixed");
    t.put("mods/mine.jar", &jar("mine", 1));
    t.import();
    let one = t.locked_local("mine", 1);
    t.put("mods/mine.jar", b"not a mod");
    t.commit(vec![one.clone()]);
    t.assemble();
    let name = format!("mine-{}.jar", &one.file.unwrap().to_hex()[..8]);
    t.assert_mods(&[&name, "mine.jar"]);
    let path = t.path("mods").join(&name);
    for n in [2, 3] {
        overwrite(&path, &jar("mine", n));
        assert!(t.import().added[0].replaces.is_some());
        t.assert_local(&[("mine", n)]);
        assert_eq!(t.local()[0].file_name, Some("mine.jar".parse().unwrap()));
        t.assemble();
        t.assert_mods(&[&name, "mine.jar"]);
        assert_eq!(fs::read(&path).unwrap(), jar("mine", n));
    }
}

/// A tracked mod's jars are shadowed, not replaced.
#[test]
fn a_tracked_mod_that_updates_itself_twice() {
    let t = Test::new("tracked-twice");
    t.commit(vec![t.locked("sodium", 1, "sodium.jar")]);
    t.assemble();
    for n in [2, 3] {
        overwrite(&t.path("mods/sodium.jar"), &jar("sodium", n));
        let added = t.import().added;
        assert_eq!(added[0].already, Some(modrinth("sodium")));
        assert_eq!(added[0].replaces, None);
        t.assemble();
        assert_eq!(fs::read(t.path("mods/sodium.jar")).unwrap(), jar("sodium", 1));
    }
    t.assert_local(&[("sodium", 2), ("sodium", 3)]);
}

/// Even if it's of the same size, at the same time.
#[test]
fn written_to_right_after_it_was_placed() {
    let t = Test::new("right-after");
    t.commit(vec![t.locked("sodium", 1, "a.jar")]);
    t.assemble();
    t.assemble();
    let path = t.path("mods/a.jar");
    let time = modified(&path);
    overwrite(&path, &jar("sodium", 2));
    set_modified(&path, time);
    assert_eq!(t.import().added.len(), 1);
}

#[test]
fn what_is_unchanged_is_not_read() {
    let t = Test::new("not-read");
    t.commit(vec![t.locked("sodium", 1, "a.jar")]);
    t.assemble();
    let list = || fs::read_to_string(t.instance.placed_path()).unwrap();
    assert!(!list().contains("stamp"));
    let path = t.path("mods/a.jar");
    age(&path);
    t.assemble();
    let listed = list();
    assert!(listed.contains("stamp"));
    t.assemble();
    assert_eq!(list(), listed);
    // So this isn't noticed.
    let time = modified(&path);
    overwrite(&path, &jar("sodium", 2));
    set_modified(&path, time);
    assert!(t.import().added.is_empty());
    t.assemble();
    assert_eq!(list(), listed);
    // But it's not removed unread, nor written over.
    t.commit(vec![t.locked("sodium", 3, "a.jar")]);
    t.assemble();
    assert_eq!(fs::read(&path).unwrap(), jar("sodium", 2));
    assert_eq!(t.files("mods").len(), 2);
    // It's the user's now.
    assert_eq!(t.import().added.len(), 1);
    t.assemble();
    t.assert_mods(&["a.jar"]);
    assert_eq!(fs::read(&path).unwrap(), jar("sodium", 3));
}

/// A stamp isn't kept for a file that is placed anew.
#[test]
fn stamps_are_of_what_is_there() {
    let t = Test::new("stamp-new");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    let path = t.path("mods/a.jar");
    age(&path);
    t.assemble();
    let time = modified(&path);
    fs::remove_file(&path).unwrap();
    t.assemble();
    overwrite(&path, &jar("a", 2));
    set_modified(&path, time);
    assert_eq!(t.import().added.len(), 1);
}

#[test]
fn a_damaged_file_is_set_aside() {
    let t = Test::new("aside");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    t.put("mods/a.jar.changed", b"an earlier one");
    t.put("mods/a.jar", b"not a zip");
    assert_eq!(t.import().skipped.len(), 1);
    assert_eq!(t.assemble().set_aside, [t.path("mods/a.jar.changed-2")]);
    t.assert_mods(&["a.jar", "a.jar.changed", "a.jar.changed-2"]);
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("a", 1));
    assert_eq!(fs::read(t.path("mods/a.jar.changed-2")).unwrap(), b"not a zip");
}

/// What was written to with its size and time kept, or by a failing disk, is
/// only found by reading all of it.
#[test]
fn reading_all_finds_what_kept_its_stamp() {
    let t = Test::new("read-all");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    let path = t.path("mods/a.jar");
    age(&path);
    // Now its stamp is recorded.
    assert_eq!(t.assemble(), Assembled::default());
    let (size, time) = (fs::metadata(&path).unwrap().len(), modified(&path));
    overwrite(&path, &vec![b'x'; size as usize]);
    set_modified(&path, time);
    assert_eq!(t.assemble(), Assembled::default(), "not read");

    let read_all = Assembly { read_all: true, dry_run: true };
    let would = t.claim.assemble_with(&t.store, read_all).unwrap();
    assert_eq!((would.set_aside, would.placed), (vec![path.clone()], vec![path.clone()]));
    assert_eq!(fs::read(&path).unwrap(), vec![b'x'; size as usize], "a dry run changes nothing");
    t.assert_mods(&["a.jar"]);

    let read_all = Assembly { read_all: true, dry_run: false };
    let done = t.claim.assemble_with(&t.store, read_all).unwrap();
    assert_eq!((done.set_aside, done.placed), (vec![t.path("mods/a.jar.changed")], vec![path]));
    assert_eq!(fs::read(t.path("mods/a.jar")).unwrap(), jar("a", 1));
}

#[test]
fn what_the_store_lacks_is_taken_back() {
    let t = Test::new("take-back");
    let a = t.locked("a", 1, "a.jar");
    t.commit(vec![a.clone()]);
    t.assemble();
    let hash = a.file.unwrap();
    overwrite(&t.store.path(&hash), b"damaged");
    assert_eq!(t.store.verify(&hash).unwrap(), Health::Damaged);
    t.claim.take_back(&t.store).unwrap();
    assert_eq!(t.store.verify(&hash).unwrap(), Health::Good);
}

#[test]
fn names_that_are_taken() {
    let t = Test::new("names");
    let suffixed =
        |m: &LockedMod, stem: &str| format!("{stem}-{}.jar", &m.file.unwrap().to_hex()[..8]);
    let (a, b) = (t.locked("a", 1, "Mod.jar"), t.locked("b", 1, "mod.jar"));
    let c = t.locked("c", 1, "c.jar");
    t.commit(vec![a.clone(), b.clone(), c.clone()]);
    t.put("mods/c.jar", b"the user's");
    t.assemble();
    let mut expected =
        vec!["Mod.jar".into(), "c.jar".into(), suffixed(&b, "mod"), suffixed(&c, "c")];
    expected.sort();
    assert_eq!(t.files("mods"), expected);
    assert_eq!(fs::read(t.path("mods/c.jar")).unwrap(), b"the user's");
    // The same again.
    t.assemble();
    assert_eq!(t.files("mods"), expected);
    // And back, once it's free.
    fs::remove_file(t.path("mods/c.jar")).unwrap();
    t.commit(vec![b, c]);
    t.assemble();
    t.assert_mods(&["c.jar", "mod.jar"]);
}

#[test]
fn names_that_are_missing_or_long() {
    let t = Test::new("odd");
    let a = LockedMod { file_name: None, ..t.locked("a", 1, "a.jar") };
    let long = format!("{}.jar", "é".repeat(125));
    let (b, c) = (t.locked("b", 1, &long), t.locked("c", 1, &long));
    t.commit(vec![a.clone(), b, c]);
    t.assemble();
    let files = t.files("mods");
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.contains(&format!("{}.jar", &a.file.unwrap().to_hex()[..16])));
    assert!(files.contains(&long));
    assert!(files.iter().all(|f| f.ends_with(".jar")), "{files:?}");
}

#[test]
fn packs_are_placed_and_the_users_left_alone() {
    let t = Test::new("packs");
    let pack = |name: &str, bytes: &[u8]| LockedContent {
        key: modrinth(name),
        version_id: None,
        version_number: None,
        file: Some(t.stored(bytes)),
        file_name: Some(name.parse().unwrap()),
        status: Status::Active,
        reason: None,
    };
    let game = LockedGame { version: "26.1".into(), data_version: None, held: false };
    let lock = Lock {
        resource_packs: vec![pack("p.zip", b"p"), pack("q.zip", b"q")],
        shader_packs: vec![pack("s.zip", b"s")],
        ..Lock::new(game.clone())
    };
    t.put("resourcepacks/mine.zip", b"mine");
    t.put("resourcepacks/mine.jar", &jar("mine", 1));
    t.claim.commit(&t.store, lock).unwrap();
    t.assemble();
    assert_eq!(t.files("resourcepacks"), ["mine.jar", "mine.zip", "p.zip", "q.zip"]);
    assert_eq!(t.files("shaderpacks"), ["s.zip"]);
    // One the user edited is theirs.
    t.put("resourcepacks/p.zip", b"edited");
    t.claim.commit(&t.store, Lock::new(game)).unwrap();
    assert_eq!(t.assemble(), Assembled::default());
    assert_eq!(t.files("resourcepacks"), ["mine.jar", "mine.zip", "p.zip"]);
    assert!(t.files("shaderpacks").is_empty());
}

#[test]
fn a_newer_list_is_left_alone() {
    let t = Test::new("newer");
    fs::write(t.instance.folder().join("instance.placed"), "format = 2\nnew = 1\n").unwrap();
    for e in [t.claim.import(&t.store).err(), t.claim.assemble(&t.store).err()] {
        assert!(matches!(e, Some(Error::Newer { format: 2, .. })), "{e:?}");
    }
}

/// Stops importing and assembling after each step. Whatever was done, doing it
/// again gets to the same end, and the user's jars are never lost or joined by
/// any of ours.
#[test]
fn crashes_at_every_step() {
    let mut steps = 0;
    loop {
        steps += 1;
        let t = Test::new("crash");
        t.put("mods/self.jar", &jar("self", 1));
        t.import();
        let own = t.locked_local("self", 1);
        t.commit(vec![
            own.clone(),
            t.locked("sodium", 1, "sodium.jar"),
            t.locked("old", 1, "old.jar"),
            t.locked("same", 1, "same.jar"),
            t.locked("broken", 1, "broken.jar"),
        ]);
        // Some with a stamp, and some without.
        t.assemble();
        age(&t.path("mods/old.jar"));
        age(&t.path("mods/same.jar"));
        t.assemble();
        t.put("mods/mine.jar", &jar("mine", 1));
        t.put("mods/sodium.jar", &jar("sodium", 9));
        t.put("mods/broken.jar", b"broken");
        t.put("mods/self.jar", &jar("self", 2));
        t.commit(vec![
            own.clone(),
            t.locked("sodium", 2, "sodium.jar"),
            t.locked("new", 1, "new.jar"),
            t.locked("same", 2, "same.jar"),
            t.locked("broken", 1, "broken.jar"),
        ]);
        let both = || {
            t.claim.import(&t.store)?;
            t.claim.assemble(&t.store)
        };
        let (result, finished) = file::after(steps, both);
        assert_eq!(result.is_ok(), finished, "{result:?}");
        // Each of the user's jars is in mods/, or in the spec and the store.
        for (name, n) in [("mine", 1), ("sodium", 9), ("self", 2)] {
            let bytes = jar(name, n);
            let in_mods = fs::read(t.path(&format!("mods/{name}.jar"))).is_ok_and(|b| b == bytes);
            let hash = {
                let path = t.dir.0.join("hash");
                fs::write(&path, &bytes).unwrap();
                hash_file(&path).unwrap()
            };
            let key = ModKey::Local(Box::new(hash));
            let imported = t.store.contains(&hash) && t.local().iter().any(|m| m.key == key);
            assert!(in_mods || imported, "{name} after {steps} steps");
        }
        // The next launch.
        t.import();
        t.assemble();
        let after = format!("after {steps} steps");
        assert_eq!(
            t.files("mods"),
            [
                "broken.jar",
                "broken.jar.changed",
                "mine.jar",
                "new.jar",
                "same.jar",
                "self.jar",
                "sodium.jar"
            ],
            "{after}"
        );
        let read = |name: &str| fs::read(t.path("mods").join(name)).unwrap();
        assert_eq!(read("sodium.jar"), jar("sodium", 2), "{after}");
        assert_eq!(read("same.jar"), jar("same", 2), "{after}");
        assert_eq!(read("self.jar"), jar("self", 2), "{after}");
        assert_eq!(read("broken.jar"), jar("broken", 1), "{after}");
        assert_eq!(read("broken.jar.changed"), b"broken", "{after}");
        let mut local: Vec<_> = t.local().into_iter().map(|m| m.key).collect();
        let expected = [("mine", 1), ("sodium", 9), ("self", 2)];
        let mut expected = expected.map(|(id, n)| self::local(&jar(id, n), &t));
        local.sort();
        expected.sort();
        assert_eq!(local, expected, "{after}");
        if finished {
            break;
        }
    }
    // It did stop in the middle of things.
    assert!(steps > 15, "{steps}");
}

/// What counts is what is in them.
#[test]
fn copies_are_ours_too() {
    let t = Test::new("copies");
    t.commit(vec![t.locked("a", 1, "a.jar"), t.locked("b", 1, "b.jar")]);
    t.assemble();
    t.put("mods/a.jar", &jar("a", 1));
    t.put("mods/b.jar", &jar("b", 1));
    assert!(t.import().added.is_empty());
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    assert_eq!(t.assemble(), Assembled::default());
    t.assert_mods(&["a.jar"]);
}

/// Or a jar the user puts back later would be taken for ours, and removed.
#[test]
fn what_was_removed_is_forgotten() {
    let t = Test::new("forgotten");
    t.commit(vec![t.locked("a", 1, "a.jar")]);
    t.assemble();
    t.commit(vec![]);
    t.assemble();
    t.put("mods/a.jar", &jar("a", 1));
    assert_eq!(t.import().added.len(), 1);
    t.assemble();
    t.assert_mods(&["a.jar"]);
}

/// The same mod and version as [`jar`], with something else in it.
fn damaged_jar(id: &str, n: u32) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", SimpleFileOptions::default()).unwrap();
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"{n}.0"}}"#);
    zip.write_all(json.as_bytes()).unwrap();
    zip.start_file("Class.class", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"flipped").unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn a_damaged_jar_is_set_aside_not_imported() {
    let t = Test::new("damaged");
    t.commit(vec![t.locked("sodium", 1, "sodium.jar")]);
    t.assemble();
    t.put("mods/sodium.jar", &damaged_jar("sodium", 1));
    let import = t.import();
    assert!(import.added.is_empty());
    let why: Vec<_> = import.skipped.iter().map(|s| &s.why).collect();
    assert!(matches!(why[..], [WhySkipped::Damaged]), "{why:?}");
    assert!(t.local().is_empty());
    assert_eq!(t.assemble().set_aside, [t.path("mods/sodium.jar.changed")]);
    t.assert_mods(&["sodium.jar", "sodium.jar.changed"]);
    assert_eq!(fs::read(t.path("mods/sodium.jar")).unwrap(), jar("sodium", 1));
    let probe = t.dir.0.join("probe");
    fs::write(&probe, damaged_jar("sodium", 1)).unwrap();
    assert!(!t.store.contains(&hash_file(&probe).unwrap()), "not taken in");
}

/// As on a computer whose store hasn't got it.
#[test]
fn a_damaged_jar_whose_original_is_gone_is_not_imported() {
    let t = Test::new("damaged-gone");
    let sodium = t.locked("sodium", 1, "sodium.jar");
    t.commit(vec![sodium.clone()]);
    t.assemble();
    fs::remove_file(t.store.path(&sodium.file.unwrap())).unwrap();
    // What was read of it too.
    fs::remove_dir_all(t.dir.0.join("meta")).unwrap();
    t.put("mods/sodium.jar", &damaged_jar("sodium", 1));
    let why: Vec<_> = t.import().skipped.into_iter().map(|s| s.why).collect();
    assert!(matches!(why[..], [WhySkipped::Damaged]), "{why:?}");
    assert!(t.local().is_empty());
    let error = t.claim.assemble(&t.store).unwrap_err();
    assert!(matches!(&error, Error::BadFiles(bad) if bad.len() == 1), "{error}");
}
