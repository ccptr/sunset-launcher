// SPDX-License-Identifier: GPL-2.0-or-later
use std::cell::Cell;

use sunset_types::{FileHash, Group, LockedGame, LockedMod, LockedPack, ModKey, PackFile, Status};

use super::*;
use crate::worlds::tests::Test;

fn left_out(path: &str) -> bool {
    ["logs", "start.sh"].contains(&path)
}

fn files(folder: &Path) -> Vec<(String, Option<String>)> {
    let files = Test::files(folder).into_iter();
    files.map(|(path, bytes)| (path, bytes.map(|b| String::from_utf8(b).unwrap()))).collect()
}

fn file(path: &str, text: &str) -> (String, Option<String>) {
    (path.to_owned(), Some(text.to_owned()))
}

fn folder(path: &str) -> (String, Option<String>) {
    (path.to_owned(), None)
}

#[test]
fn a_servers_folder_is_copied() {
    let t = Test::server("copied");
    t.put("server.properties", "level-name=w\n");
    t.put("config/a.toml", "a");
    t.put("logs/latest.log", "lines");
    t.put("start.sh", "theirs");
    t.put(".sunset-1-2-3.part", "unfinished");
    t.put("w/level.dat", "level");
    t.put("w/session.lock", "☃");
    let to = t.outside("out");
    let left = t.claim().copy_game(&to, left_out, || true).unwrap();
    assert_eq!(left, ["logs", "start.sh"]);
    let expected = [
        folder("config"),
        file("config/a.toml", "a"),
        file("server.properties", "level-name=w\n"),
        folder("w"),
        file("w/level.dat", "level"),
    ];
    assert_eq!(files(&to), expected);

    let error = t.claim().copy_game(&to, left_out, || true).unwrap_err();
    assert!(matches!(error, Error::File { .. }), "it's there now: {error}");
    let error = t.claim().copy_game(&t.outside("other"), left_out, || false).unwrap_err();
    assert!(matches!(error, Error::Cancelled), "{error}");
}

#[test]
fn an_open_world_is_not_copied() {
    let t = Test::server("open");
    t.world("world", 4000);
    let _game = t.open("world");
    let error = t.claim().copy_game(&t.outside("out"), left_out, || true).unwrap_err();
    assert!(matches!(&error, Error::WorldOpen(name) if name == "world"), "{error}");
}

#[test]
#[cfg(unix)]
fn links_are_followed() {
    use std::os::unix::fs::symlink;
    let t = Test::server("links");
    t.put("config/a.toml", "a");
    fs::create_dir_all(t.outside("elsewhere")).unwrap();
    fs::write(t.outside("elsewhere/b.toml"), "b").unwrap();
    symlink(t.outside("elsewhere"), t.path("more")).unwrap();
    symlink(t.path("config/a.toml"), t.path("a.toml")).unwrap();
    let to = t.outside("out");
    t.claim().copy_game(&to, left_out, || true).unwrap();
    let expected = [
        file("a.toml", "a"),
        folder("config"),
        file("config/a.toml", "a"),
        folder("more"),
        file("more/b.toml", "b"),
    ];
    assert_eq!(files(&to), expected);
    assert!(!fs::symlink_metadata(to.join("more")).unwrap().is_symlink());

    symlink(t.path("config"), t.path("config/loop")).unwrap();
    let error = t.claim().copy_game(&t.outside("again"), left_out, || true).unwrap_err();
    assert!(error.to_string().contains("a link to a folder that it's in"), "{error}");
}

fn stored(t: &Test, text: &str) -> FileHash {
    let path = t.outside("download");
    fs::write(&path, text).unwrap();
    let store = Store::open(&t.outside("")).unwrap();
    store.import(&path).unwrap()
}

fn locked_mod(name: &str, file: Option<FileHash>, status: Status) -> LockedMod {
    LockedMod {
        key: ModKey::Modrinth(name.into()),
        mod_id: Some(name.into()),
        group: Group::User,
        version_id: Some(format!("{name}-1").into()),
        version_number: Some("1".into()),
        file,
        file_name: Some(format!("{name}.jar").parse().unwrap()),
        droppable: true,
        status,
        reason: None,
        shadowed_by: None,
    }
}

#[test]
fn a_lock_is_placed() {
    let t = Test::server("placed");
    let store = Store::open(&t.outside("")).unwrap();
    let game = LockedGame { version: "26.1".into(), data_version: None, held: false };
    let pack_file =
        |path: &str, text| PackFile { path: path.parse().unwrap(), hash: stored(&t, text) };
    let pack = LockedPack {
        key: ModKey::Modrinth("pack".into()),
        version_id: "1".into(),
        version_number: "1".into(),
        status: PackStatus::Active,
        files: vec![
            pack_file("config/a.toml", "a"),
            pack_file("world/level.dat", "level"),
            pack_file("start.sh", "the pack's"),
        ],
    };
    let mods = vec![
        locked_mod("lib", Some(stored(&t, "lib")), Status::Active),
        locked_mod("zoom", Some(stored(&t, "zoom")), Status::OtherSide),
        locked_mod("gone", None, Status::Suspended),
    ];
    let lock = Lock { pack: Some(pack), mods, ..Lock::new(game) };
    let to = t.outside("out");
    let asked = Cell::new(0);
    let go_on = || {
        asked.set(asked.get() + 1);
        true
    };
    let left = place_lock(&store, &lock, &to, left_out, go_on).unwrap();
    assert_eq!(left, ["start.sh"]);
    assert_eq!(asked.get(), 3);
    let expected = [
        folder("config"),
        file("config/a.toml", "a"),
        folder("mods"),
        file("mods/lib.jar", "lib"),
        folder("world"),
        file("world/level.dat", "level"),
    ];
    assert_eq!(files(&to), expected);

    let mut bad = lock.clone();
    bad.mods[0].file = Some(FileHash::from_bytes([7; 64]));
    let error = place_lock(&store, &bad, &t.outside("bad"), left_out, || true).unwrap_err();
    assert!(matches!(&error, Error::BadFiles(bad) if bad.len() == 1), "{error}");
    assert!(!t.outside("bad").exists(), "nothing is placed");
}

#[test]
fn a_folder_is_copied_over_what_is_there() {
    let t = Test::new("folder");
    let game = t.instance.game();
    for (path, text) in
        [("config/a.toml", "edited"), ("config/sub/b.toml", "b"), ("config/c.toml", "c")]
    {
        let path = game.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let to = t.outside("out");
    fs::create_dir_all(to.join("config")).unwrap();
    fs::write(to.join("config/a.toml"), "the pack's").unwrap();
    fs::write(to.join("config/d.toml"), "d").unwrap();
    let leave_out = |path: &str| path == "config/sub/b.toml";
    let left = t.claim().copy_folder("config", &to, leave_out, || true).unwrap();
    assert_eq!(left, ["config/sub/b.toml"]);
    let expected = [
        folder("config"),
        file("config/a.toml", "edited"),
        file("config/c.toml", "c"),
        file("config/d.toml", "d"),
        folder("config/sub"),
    ];
    assert_eq!(files(&to), expected);
    let none = t.claim().copy_folder("nothing", &to, leave_out, || true).unwrap();
    assert!(none.is_empty() && !to.join("nothing").exists());
}
