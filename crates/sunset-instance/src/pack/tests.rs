// SPDX-License-Identifier: GPL-2.0-or-later
use sunset_store::Health;
use sunset_types::{LockedGame, LockedPack, PackStatus};

use super::*;
use crate::{Claim, Instance, Instances};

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
}

/// Paths and contents.
type Files<'a> = &'a [(&'a str, &'a str)];

impl Test {
    fn new(name: &str) -> Self {
        Self::on(name, "client")
    }

    fn on(name: &str, side: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sunset-pack-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // As kept files have their real path.
        let dir = Dir(fs::canonicalize(dir).unwrap());
        let spec = format!(
            "format = 1\nname = \"T\"\n[game]\nside = \"{side}\"\npolicy = \"latest-release\""
        );
        let spec = toml::from_str(&spec);
        let store = Store::open(&dir.0).unwrap();
        let instance = Instances::open(&dir.0).unwrap().create(&spec.unwrap()).unwrap();
        Self { dir, store, instance }
    }

    fn claim(&self) -> Claim {
        self.instance.claim(&self.store).unwrap()
    }

    fn path(&self, path: &str) -> PathBuf {
        fs::canonicalize(self.instance.game()).unwrap().join(path)
    }

    fn put(&self, path: &str, text: &str) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn stored(&self, text: &str) -> FileHash {
        let path = self.dir.0.join("download");
        fs::write(&path, text).unwrap();
        self.store.import(&path).unwrap()
    }

    fn lock(&self, files: Files) -> Lock {
        let game = LockedGame { version: "26.1".into(), data_version: None, held: false };
        let files = files
            .iter()
            .map(|(path, text)| PackFile { path: path.parse().unwrap(), hash: self.stored(text) });
        let pack = LockedPack {
            key: ModKey::Modrinth("pack".into()),
            version_id: "1".into(),
            version_number: "1".into(),
            status: PackStatus::Active,
            files: files.collect(),
        };
        Lock { pack: Some(pack), ..Lock::new(game) }
    }

    fn commit(&self, files: Files) -> Vec<Kept> {
        let lock = self.lock(files);
        self.claim().commit(&self.store, lock).unwrap()
    }

    fn rollback(&self) -> Vec<Kept> {
        self.claim().rollback(&self.store).unwrap().1
    }

    /// Every file in `game/` and what is in it.
    fn files(&self) -> Vec<(String, String)> {
        fn walk(root: &Path, folder: &Path, found: &mut Vec<(String, String)>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if fs::symlink_metadata(&path).unwrap().is_dir() {
                    walk(root, &path, found);
                } else {
                    let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                    let name = name.replace(std::path::MAIN_SEPARATOR, "/");
                    found.push((name, fs::read_to_string(&path).unwrap_or_default()));
                }
            }
        }
        let mut found = Vec::new();
        let game = self.instance.game();
        walk(&game, &game, &mut found);
        found.sort();
        found
    }

    #[track_caller]
    fn assert_files(&self, files: Files) {
        let mut files: Vec<_> =
            files.iter().map(|(p, t)| ((*p).to_owned(), (*t).to_owned())).collect();
        files.sort();
        assert_eq!(self.files(), files);
    }

    fn edited(&self, path: &str) -> Kept {
        let pack_new = Some(self.path(&format!("{path}.pack-new")));
        Kept { path: self.path(path), why: WhyKept::Edited, pack_new }
    }
}

#[test]
fn files_come_change_and_go() {
    let t = Test::new("come");
    assert_eq!(t.commit(&[("options.txt", "1"), ("config/a/b.toml", "1"), ("c", "1")]), []);
    t.assert_files(&[("options.txt", "1"), ("config/a/b.toml", "1"), ("c", "1")]);
    assert_eq!(t.commit(&[("options.txt", "2"), ("c", "1"), ("d", "1")]), []);
    t.assert_files(&[("options.txt", "2"), ("c", "1"), ("d", "1")]);
    // With the folders that were there for them.
    assert!(!t.path("config").exists());
    assert!(t.instance.game().is_dir());
    assert_eq!(t.rollback(), []);
    t.assert_files(&[("options.txt", "1"), ("config/a/b.toml", "1"), ("c", "1")]);
    assert_eq!(t.rollback(), []);
    t.assert_files(&[("options.txt", "2"), ("c", "1"), ("d", "1")]);
}

#[test]
fn edited_files_are_kept() {
    let t = Test::new("edited");
    let first: Files = &[("same", "1"), ("changed", "1"), ("gone", "1"), ("equal", "1")];
    t.commit(first);
    for path in ["same", "changed", "gone"] {
        t.put(path, "mine");
    }
    t.put("equal", "2");
    // It was there before the pack had it.
    t.put("new", "mine");
    let second: Files = &[("same", "1"), ("changed", "2"), ("equal", "2"), ("new", "2")];
    let gone = Kept { path: t.path("gone"), why: WhyKept::Edited, pack_new: None };
    assert_eq!(t.commit(second), [gone, t.edited("changed"), t.edited("new")]);
    let mine: Files = &[
        ("same", "mine"),
        ("changed", "mine"),
        ("changed.pack-new", "2"),
        ("gone", "mine"),
        ("equal", "2"),
        ("new", "mine"),
        ("new.pack-new", "2"),
    ];
    t.assert_files(mine);
    // Nothing more to say until the pack changes them again.
    assert_eq!(t.commit(second), []);
    t.assert_files(mine);
    // Taking the pack's makes it the pack's again.
    fs::rename(t.path("changed.pack-new"), t.path("changed")).unwrap();
    let third: Files = &[("same", "1"), ("changed", "3"), ("equal", "2"), ("new", "3")];
    assert_eq!(t.commit(third), [t.edited("new")]);
    assert_eq!(fs::read_to_string(t.path("changed")).unwrap(), "3");
    assert_eq!(fs::read_to_string(t.path("new.pack-new")).unwrap(), "3");
}

#[test]
fn deleted_files_come_back_only_when_the_pack_changes_them() {
    let t = Test::new("deleted");
    t.commit(&[("a", "1"), ("b", "1"), ("c", "1")]);
    for path in ["a", "b", "c"] {
        fs::remove_file(t.path(path)).unwrap();
    }
    assert_eq!(t.commit(&[("a", "1"), ("b", "2")]), []);
    t.assert_files(&[("b", "2")]);
}

#[test]
fn edited_files_are_kept_by_a_rollback() {
    let t = Test::new("back");
    t.commit(&[("a", "1"), ("b", "1")]);
    t.commit(&[("a", "2"), ("b", "2")]);
    t.put("a", "mine");
    assert_eq!(t.rollback(), [t.edited("a")]);
    t.assert_files(&[("a", "mine"), ("a.pack-new", "1"), ("b", "1")]);
}

#[test]
fn suspending_leaves_files_and_removing_takes_them() {
    let t = Test::new("suspend");
    let files: Files = &[("config/a", "1"), ("config/b", "1"), ("resourcepacks/c.zip", "1")];
    t.commit(files);
    t.put("config/b", "mine");
    let mut lock = t.lock(files);
    lock.pack.as_mut().unwrap().status = PackStatus::Suspended;
    assert_eq!(t.claim().commit(&t.store, lock).unwrap(), []);
    assert_eq!(t.files().len(), 3);
    let none = Lock { pack: None, ..t.lock(&[]) };
    let kept = t.claim().commit(&t.store, none).unwrap();
    assert_eq!(kept, [Kept { path: t.path("config/b"), why: WhyKept::Edited, pack_new: None }]);
    t.assert_files(&[("config/b", "mine")]);
}

#[test]
fn files_and_folders_take_each_others_place() {
    let t = Test::new("swap");
    t.commit(&[("a", "1"), ("b/c", "1")]);
    assert_eq!(t.commit(&[("a/c", "2"), ("b", "2")]), []);
    t.assert_files(&[("a/c", "2"), ("b", "2")]);
    // Unless the user has something there.
    t.put("a/mine", "mine");
    let kept = t.commit(&[("a", "3"), ("b/c", "3")]);
    let a =
        Kept { path: t.path("a"), why: WhyKept::NotAFile, pack_new: Some(t.path("a.pack-new")) };
    assert_eq!(kept, [a]);
    t.assert_files(&[("a/mine", "mine"), ("a.pack-new", "3"), ("b/c", "3")]);
    fs::remove_dir_all(t.path("b")).unwrap();
    t.put("b", "mine");
    let kept = t.commit(&[("a", "3"), ("b/c", "4")]);
    let b = Kept { path: t.path("b/c"), why: WhyKept::Unreachable, pack_new: None };
    assert_eq!(kept, [b]);
    assert_eq!(fs::read_to_string(t.path("b")).unwrap(), "mine");
}

#[test]
fn nothing_is_lost_if_only_the_case_changes() {
    let t = Test::new("case");
    t.commit(&[("Config/A.json", "1"), ("same", "1")]);
    t.commit(&[("config/a.json", "1"), ("same", "1")]);
    assert_eq!(fs::read_to_string(t.path("config/a.json")).unwrap(), "1");
    assert_eq!(t.files().len(), 2);
}

#[test]
fn overlapping_files_are_refused() {
    let t = Test::new("overlap");
    t.commit(&[("x", "1")]);
    for files in [
        [("a", "1"), ("a", "2")],
        [("config/a", "1"), ("Config/A", "1")],
        [("a", "1"), ("a/b/c", "1")],
        [("A/b", "1"), ("a", "1")],
        [("saves/w/a", "1"), ("saves/w/a/b", "1")],
        [("saves/w", "1"), ("saves/w/a", "1")],
    ] {
        let e = t.claim().commit(&t.store, t.lock(&files)).unwrap_err();
        assert!(matches!(e, Error::Overlap(..)), "{files:?}: {e}");
    }
    // Names that only start the same aren't in each other's place.
    assert_eq!(t.commit(&[("x", "1"), ("a", "1"), ("a.txt", "1"), ("ab/c", "1")]), []);
}

#[test]
fn worlds_are_placed_once() {
    let t = Test::new("worlds");
    t.put("saves/Mine/level.dat", "mine");
    let first: Files = &[
        ("saves/Pack/level.dat", "1"),
        ("saves/Pack/region/r.mca", "1"),
        ("saves/Mine/level.dat", "1"),
        ("saves/Mine/icon.png", "1"),
        ("saves/readme.txt", "1"),
    ];
    let placed: Files = &[
        ("saves/Mine/level.dat", "mine"),
        ("saves/Pack/level.dat", "1"),
        ("saves/Pack/region/r.mca", "1"),
        ("saves/readme.txt", "1"),
    ];
    assert_eq!(t.commit(first), []);
    t.assert_files(placed);
    // Never updated, whether it was played or not.
    let second: Files =
        &[("saves/Pack/level.dat", "2"), ("saves/Pack/new", "2"), ("saves/Two/level.dat", "2")];
    assert_eq!(t.commit(second), []);
    let both: Vec<_> = placed.iter().copied().chain([("saves/Two/level.dat", "2")]).collect();
    t.assert_files(&both);
    // Nor by a rollback, or if the pack drops it.
    assert_eq!(t.rollback(), []);
    t.assert_files(&both);
    assert_eq!(t.commit(&[]), []);
    t.assert_files(&both);
}

#[test]
fn a_servers_worlds_are_folders_with_a_level_dat() {
    let t = Test::on("server-worlds", "server");
    t.put("world/level.dat", "mine");
    let first: Files = &[
        ("world/level.dat", "1"),
        ("world/region/r.mca", "1"),
        ("lobby/level.dat", "1"),
        ("lobby/DIM-1/region/r.mca", "1"),
        // Not at the top.
        ("config/a/level.dat", "1"),
        ("server.properties", "1"),
    ];
    assert_eq!(t.commit(first), []);
    let lobby: Files = &[("lobby/level.dat", "1"), ("lobby/DIM-1/region/r.mca", "1")];
    fn with<'a>(lobby: Files<'a>, files: Files<'a>) -> Vec<(&'a str, &'a str)> {
        [("world/level.dat", "mine")].iter().chain(lobby).chain(files).copied().collect()
    }
    t.assert_files(&with(lobby, &[("config/a/level.dat", "1"), ("server.properties", "1")]));
    // Never updated, and the rest is like any pack file.
    let second: Files =
        &[("lobby/level.dat", "2"), ("config/a/level.dat", "2"), ("server.properties", "2")];
    assert_eq!(t.commit(second), []);
    t.assert_files(&with(lobby, &[("config/a/level.dat", "2"), ("server.properties", "2")]));
    // Nor removed when the pack drops them.
    assert_eq!(t.commit(&[]), []);
    t.assert_files(&with(lobby, &[]));
}

#[test]
fn deleted_worlds_come_back_only_when_the_pack_changes_them() {
    let t = Test::new("world-deleted");
    let a: Files = &[("saves/A/level.dat", "1")];
    t.commit(a);
    fs::remove_dir_all(t.path("saves/A")).unwrap();
    t.commit(&[a[0], ("x", "1")]);
    assert!(!t.path("saves/A").exists());
    t.commit(&[("saves/A/level.dat", "2")]);
    t.assert_files(&[("saves/A/level.dat", "2")]);
    fs::remove_dir_all(t.path("saves/A")).unwrap();
    t.rollback();
    assert!(!t.path("saves/A").exists());
}

#[test]
fn nothing_changes_if_a_file_is_bad() {
    let t = Test::new("bad");
    t.commit(&[("a", "1")]);
    let lock = t.lock(&[("a", "2"), ("b", "2"), ("saves/A/level.dat", "3")]);
    let path = t.store.path(&t.stored("2"));
    let good = fs::read(&path).unwrap();
    fs::write(&path, "x").unwrap();
    fs::remove_file(t.store.path(&t.stored("3"))).unwrap();
    let old = t.instance.lock().unwrap();
    let Err(Error::BadFiles(bad)) = t.claim().commit(&t.store, lock.clone()) else { panic!() };
    let mut health: Vec<_> = bad.iter().map(|b| format!("{:?}", b.health)).collect();
    health.sort();
    // Once each.
    assert_eq!(health, ["Damaged", "Missing"]);
    assert!(bad.iter().all(|b| b.key == ModKey::Modrinth("pack".into())));
    assert_eq!(t.instance.lock().unwrap(), old);
    t.assert_files(&[("a", "1")]);
    fs::write(&path, good).unwrap();
    t.stored("3");
    t.claim().commit(&t.store, lock).unwrap();
    t.assert_files(&[("a", "2"), ("b", "2"), ("saves/A/level.dat", "3")]);
}

/// Where a crash happens once the journal is there, but nothing was carried out.
fn interrupted(t: &Test, lock: &Lock) {
    let claim = t.claim();
    for steps in 1.. {
        let (result, finished) =
            file::after(steps, || claim.commit(&t.store, lock.clone()).map(drop));
        assert!(result.is_err() && !finished);
        if t.instance.journal_path().exists() {
            return;
        }
    }
}

#[test]
fn a_file_that_goes_bad_after_a_crash_can_be_downloaded_again() {
    let t = Test::new("bad-later");
    t.commit(&[("a", "1")]);
    let lock = t.lock(&[("a", "2")]);
    interrupted(&t, &lock);
    let hash = t.stored("2");
    fs::remove_file(t.store.path(&hash)).unwrap();
    let Err(Error::BadFiles(bad)) = t.instance.claim(&t.store) else { panic!() };
    assert_eq!((bad[0].hash, bad[0].health), (hash, Health::Missing));
    // It can still be read, and has already changed.
    assert!(t.instance.lock().unwrap().unwrap().same_as(&lock));
    t.stored("2");
    assert_eq!(t.claim().recovered(), []);
    t.assert_files(&[("a", "2")]);
}

#[test]
fn what_is_edited_after_a_crash_is_kept() {
    let t = Test::new("edit-later");
    t.commit(&[("a", "1"), ("b", "1")]);
    interrupted(&t, &t.lock(&[("a", "2"), ("c", "2"), ("saves/A/x", "2")]));
    for path in ["a", "b", "c", "saves/A/level.dat"] {
        t.put(path, "mine");
    }
    let b = Kept { path: t.path("b"), why: WhyKept::Edited, pack_new: None };
    assert_eq!(t.claim().recovered(), [b, t.edited("a"), t.edited("c")]);
    t.assert_files(&[
        ("a", "mine"),
        ("a.pack-new", "2"),
        ("b", "mine"),
        ("c", "mine"),
        ("c.pack-new", "2"),
        // Not mixed with the pack's.
        ("saves/A/level.dat", "mine"),
    ]);
}

const OLD: Files = &[
    ("changed", "1"),
    ("config/deep/gone", "1"),
    ("edited", "1"),
    ("edited-gone", "1"),
    ("folder/x", "1"),
    ("same", "1"),
];
const NEW: Files = &[
    ("changed", "2"),
    ("edited", "2"),
    ("folder", "2"),
    ("new/deep/a", "2"),
    ("new/deep/b", "2"),
    ("same", "1"),
    ("saves/W/level.dat", "2"),
    ("saves/W/region/r.mca", "2"),
];

/// Installs the old files and edits some. What there is then.
fn edited(t: &Test) -> Vec<(String, String)> {
    t.commit(OLD);
    t.put("edited", "mine");
    t.put("edited-gone", "mine");
    t.files()
}

const AFTER: Files = &[
    ("changed", "2"),
    ("edited", "mine"),
    ("edited-gone", "mine"),
    ("edited.pack-new", "2"),
    ("folder", "2"),
    ("new/deep/a", "2"),
    ("new/deep/b", "2"),
    ("same", "1"),
    ("saves/W/level.dat", "2"),
    ("saves/W/region/r.mca", "2"),
];

fn is_new(t: &Test) -> bool {
    let files = t.instance.lock().unwrap().unwrap().pack.unwrap().files;
    files.iter().any(|f| f.path.as_str() == "changed" && f.hash == t.stored("2"))
}

/// Stops a commit after each of its steps in turn. After the next launcher
/// claims the instance, its files are those of the lock it had after the crash.
#[test]
fn a_crash_leaves_a_commit_fully_old_or_fully_new() {
    let (mut olds, mut news) = (0, 0);
    for steps in 1.. {
        let t = Test::new("crash");
        let before = edited(&t);
        let lock = t.lock(NEW);
        let claim = t.claim();
        let (result, finished) = file::after(steps, || claim.commit(&t.store, lock));
        assert_eq!(result.is_ok(), finished, "{result:?}");
        let new = is_new(&t);
        if !new {
            assert_eq!(t.files(), before, "after {steps} steps");
        }
        // No file is ever half there.
        for (path, text) in t.files().iter().filter(|(p, _)| !p.contains(".part")) {
            assert!(["1", "2", "mine"].contains(&text.as_str()), "{path}: {text:?}");
        }
        let world =
            [t.path("saves/W"), t.path("saves/W/level.dat"), t.path("saves/W/region/r.mca")];
        let there = world.iter().filter(|p| p.exists()).count();
        assert!(there == 0 || there == 3, "half a world after {steps} steps");
        drop(claim);
        let claim = t.claim();
        assert_eq!(is_new(&t), new, "after {steps} steps");
        assert!(!t.instance.journal_path().exists());
        match new {
            true => t.assert_files(AFTER),
            false => assert_eq!(t.files(), before, "after {steps} steps"),
        }
        if new && !finished {
            let gone = Kept { path: t.path("edited-gone"), why: WhyKept::Edited, pack_new: None };
            // Unless only removing the journal was left, they're reported again.
            assert!(
                claim.recovered() == [gone, t.edited("edited")] || claim.recovered().is_empty(),
                "after {steps} steps: {:?}",
                claim.recovered()
            );
        }
        match new {
            true => news += 1,
            false => olds += 1,
        }
        if finished {
            break;
        }
    }
    assert!(olds > 2 && news > 20, "{olds} and {news}");
}

#[test]
fn a_crash_leaves_a_rollback_fully_old_or_fully_new() {
    let (mut olds, mut news) = (0, 0);
    for steps in 1.. {
        let t = Test::new("crash-back");
        t.commit(OLD);
        t.commit(NEW);
        let before = t.files();
        let claim = t.claim();
        let (_, finished) = file::after(steps, || claim.rollback(&t.store));
        let forward = is_new(&t);
        drop(claim);
        t.claim();
        assert_eq!(is_new(&t), forward);
        match forward {
            true => assert_eq!(t.files(), before, "after {steps} steps"),
            false => {
                let worlds = NEW.iter().filter(|(p, _)| p.starts_with("saves/"));
                t.assert_files(&OLD.iter().chain(worlds).copied().collect::<Vec<_>>());
            }
        }
        match forward {
            true => olds += 1,
            false => news += 1,
        }
        if finished {
            break;
        }
    }
    assert!(olds > 2 && news > 10, "{olds} and {news}");
}

#[test]
fn crashing_again_while_recovering_is_fine() {
    for first in (1..).step_by(3) {
        let t = Test::new("again");
        edited(&t);
        let lock = t.lock(NEW);
        let claim = t.claim();
        let (_, finished) = file::after(first, || claim.commit(&t.store, lock));
        drop(claim);
        let new = is_new(&t);
        for second in 1.. {
            let (claim, finished) = file::after(second, || t.instance.claim(&t.store));
            drop(claim);
            assert_eq!(is_new(&t), new, "after {first}, then {second}");
            if finished {
                break;
            }
        }
        if new {
            t.assert_files(AFTER);
        }
        if finished {
            break;
        }
    }
}

/// The same launcher carries on after an error, such as a full disk.
#[test]
fn a_failed_commit_is_finished_by_the_next() {
    let t = Test::new("next");
    t.commit(&[("a", "1"), ("b", "1")]);
    t.put("a", "mine");
    t.put("b", "mine");
    let (second, third) = (t.lock(&[("a", "2"), ("b", "2")]), t.lock(&[("a", "2"), ("b", "3")]));
    interrupted(&t, &second);
    // Those of both, each once.
    let kept = t.claim().commit(&t.store, third).unwrap();
    assert_eq!(kept, [t.edited("b")]);
    t.assert_files(&[("a", "mine"), ("a.pack-new", "2"), ("b", "mine"), ("b.pack-new", "3")]);

    let t = Test::new("next-same");
    t.commit(&[("a", "1")]);
    t.put("a", "mine");
    let claim = t.claim();
    let second = t.lock(&[("a", "2")]);
    for steps in 1.. {
        let _ = file::after(steps, || claim.commit(&t.store, second.clone()));
        if t.instance.journal_path().exists() {
            break;
        }
    }
    assert_eq!(claim.commit(&t.store, second).unwrap(), [t.edited("a")]);
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn nothing_is_written_outside_the_game_folder() {
        let t = Test::new("outside");
        let outside = t.dir.0.join("outside");
        fs::create_dir_all(outside.join("deep")).unwrap();
        fs::write(outside.join("a"), "1").unwrap();
        symlink(&outside, t.path("config")).unwrap();
        symlink(&outside, t.path("saves")).unwrap();
        symlink("nowhere", t.path("dangling")).unwrap();
        let unreachable =
            |path: &str| Kept { path: t.path(path), why: WhyKept::Unreachable, pack_new: None };
        let all = ["config/a", "config/deep/b", "dangling/c", "saves/W"].map(unreachable);
        let files: Files = &[
            ("config/a", "1"),
            ("config/deep/b", "1"),
            ("dangling/c", "1"),
            ("saves/W/level.dat", "1"),
        ];
        assert_eq!(t.commit(files), all);
        // Nor removed, though it's what the pack has.
        let kept = t.commit(&[]);
        assert_eq!(kept, ["config/a", "config/deep/b", "dangling/c"].map(unreachable));
        assert_eq!(fs::read_to_string(outside.join("a")).unwrap(), "1");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 2);
        assert_eq!(fs::read_dir(outside.join("deep")).unwrap().count(), 0);
    }

    #[test]
    fn links_inside_are_followed_and_linked_files_kept() {
        let t = Test::new("inside");
        fs::create_dir(t.path("real")).unwrap();
        symlink("real", t.path("config")).unwrap();
        let target = t.dir.0.join("dotfile");
        fs::write(&target, "mine").unwrap();
        symlink(&target, t.path("linked")).unwrap();
        let linked = Kept {
            path: t.path("linked"),
            why: WhyKept::NotAFile,
            pack_new: Some(t.path("linked.pack-new")),
        };
        assert_eq!(t.commit(&[("config/a", "1"), ("linked", "1")]), [linked]);
        assert_eq!(fs::read_to_string(t.path("real/a")).unwrap(), "1");
        assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
        // Nor is the pack's written to where a link leads.
        fs::remove_file(t.path("linked.pack-new")).unwrap();
        symlink(&target, t.path("linked.pack-new")).unwrap();
        let kept = t.commit(&[("config/a", "1"), ("linked", "2")]);
        let linked = Kept { path: t.path("linked"), why: WhyKept::NotAFile, pack_new: None };
        assert_eq!(kept, [linked]);
        assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
        // The link to the folder stays.
        t.commit(&[]);
        assert!(!t.path("real/a").exists());
        assert!(fs::symlink_metadata(t.path("config")).unwrap().is_symlink());
    }

    #[test]
    fn a_linked_game_folder_is_fine() {
        let t = Test::new("moved");
        let elsewhere = t.dir.0.join("elsewhere");
        fs::rename(t.instance.game(), &elsewhere).unwrap();
        symlink(&elsewhere, t.instance.game()).unwrap();
        assert_eq!(t.commit(&[("config/a", "1")]), []);
        assert_eq!(fs::read_to_string(elsewhere.join("config/a")).unwrap(), "1");
    }

    #[test]
    fn a_file_that_cant_be_read_is_kept() {
        let t = Test::new("unreadable");
        t.commit(&[("a", "1")]);
        fs::set_permissions(t.path("a"), fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(t.path("a")).is_ok() {
            return; // root can read everything
        }
        let a = Kept {
            path: t.path("a"),
            why: WhyKept::NotAFile,
            pack_new: Some(t.path("a.pack-new")),
        };
        assert_eq!(t.commit(&[("a", "2")]), [a]);
    }
}

/// A resource pack the user added that the pack has too is the pack's to change
/// as long as it has it.
#[test]
fn assembling_leaves_the_packs_files_alone() {
    use sunset_types::{LockedContent, Status};
    let t = Test::new("assemble");
    let content = |t: &Test, text: &str| LockedContent {
        key: ModKey::Modrinth("faithful".into()),
        version_id: None,
        version_number: None,
        file: Some(t.stored(text)),
        file_name: Some("f.zip".parse().unwrap()),
        status: Status::Active,
        reason: None,
    };
    let lock = |files: Files, text: Option<&str>| Lock {
        resource_packs: text.map(|text| content(&t, text)).into_iter().collect(),
        ..t.lock(files)
    };
    let pack: Files = &[("resourcepacks/f.zip", "1")];
    let run = |lock: Lock| {
        let claim = t.claim();
        let kept = claim.commit(&t.store, lock).unwrap();
        claim.assemble(&t.store).unwrap();
        kept
    };
    run(lock(&[], Some("1")));
    assert_eq!(run(lock(pack, Some("1"))), []);
    t.assert_files(pack);
    // The user's is removed, or updated.
    run(lock(pack, None));
    t.assert_files(pack);
    run(lock(&[], Some("1")));
    run(lock(pack, Some("1")));
    run(lock(pack, Some("2")));
    assert_eq!(t.files().len(), 2);
    assert_eq!(fs::read_to_string(t.path("resourcepacks/f.zip")).unwrap(), "1");
    // The pack's is removed.
    run(lock(&[], Some("1")));
    t.assert_files(pack);
}
