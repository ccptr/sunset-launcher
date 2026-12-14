// SPDX-License-Identifier: GPL-2.0-or-later
//! Repairs of installed instances: the store's files, what was placed from
//! them, and the game's files.
#![cfg(debug_assertions)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use common::*;
use sunset_core::*;
use sunset_mojang::Folder;
use sunset_store::Health;
use sunset_types::*;

/// Writes over all of it, keeping its size.
fn damage(path: &Path) {
    let size = fs::metadata(path).unwrap().len() as usize;
    fs::write(path, vec![b'x'; size]).unwrap();
}

fn repair_with(t: &Test, options: RepairOptions) -> Result<Repaired, RepairError> {
    let job = t.launcher.repair(t.id(), options, |event| {
        if let EventKind::Question(question) = event.kind {
            panic!("nothing to ask: {question:?}");
        }
    });
    job.wait().unwrap()
}

fn repair(t: &Test) -> Repaired {
    repair_with(t, RepairOptions::default()).unwrap()
}

fn report(t: &Test) -> Repaired {
    repair_with(t, RepairOptions { report_only: true, ..RepairOptions::default() }).unwrap()
}

/// `zoom` and `lib` on 26.1, installed, and the game's files there as a
/// launch puts them.
fn installed() -> (Test, Server) {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    t.update().unwrap();
    // As a launch would, without running anything.
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.assemble(t.launcher.store()).unwrap();
    drop(claim);
    // The tests' Java is the user's own, which isn't checked.
    let java = t.folder.join("java");
    fs::write(&java, "").unwrap();
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.java.path = Some(java.to_str().unwrap().to_owned())).unwrap();
    drop(claim);
    // The first repair downloads the game's files, which no launch has.
    let first = repair(&t);
    assert!(first.damaged.is_empty() && first.game.is_none(), "{first:?}");
    (t, server)
}

fn zoom(t: &Test) -> (FileHash, PathBuf) {
    let lock = t.lock();
    let zoom = lock.mods.iter().find(|m| m.key == key("zoom")).unwrap();
    let name = zoom.file_name.as_ref().unwrap().to_string();
    (zoom.file.unwrap(), t.instance.game().join("mods").join(name))
}

fn client_jar(t: &Test) -> PathBuf {
    Folder::new(t.folder.join("data/mojang")).client(&"26.1".parse().unwrap())
}

#[test]
fn nothing_is_wrong_after_installing() {
    let (t, _server) = installed();
    let found = report(&t);
    assert!(found.all_good(), "{found:?}");
    assert!(found.report_only);
    assert!(repair(&t).all_good());
}

#[test]
fn an_instance_that_isnt_installed() {
    let t = on_26_1();
    assert!(matches!(repair_with(&t, RepairOptions::default()), Err(RepairError::NotInstalled(_))));
}

#[test]
fn a_damaged_stored_file_is_taken_back_from_where_it_was_placed() {
    let (t, _server) = installed();
    let (hash, _) = zoom(&t);
    let store = t.launcher.store();
    damage(&store.path(&hash));
    let downloads = t.fake.downloads.load(Ordering::Relaxed);

    let found = report(&t);
    let stored = [StoredFile {
        of: Of::Content(key("zoom")),
        hash,
        health: Health::Damaged,
        repaired: false,
    }];
    assert_eq!(found.stored, stored);
    assert_eq!(store.verify(&hash).unwrap(), Health::Damaged, "only reported");

    let done = repair(&t);
    assert_eq!(done.stored, [StoredFile { repaired: true, ..stored[0].clone() }]);
    assert_eq!(store.verify(&hash).unwrap(), Health::Good);
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), downloads, "nothing downloaded");
}

#[test]
fn what_is_damaged_in_both_places_is_downloaded_and_placed_again() {
    let (t, _server) = installed();
    let (hash, placed) = zoom(&t);
    let store = t.launcher.store();
    damage(&store.path(&hash));
    damage(&placed);
    let downloads = t.fake.downloads.load(Ordering::Relaxed);

    let found = report(&t);
    assert_eq!(found.stored.len(), 1);
    assert!(!found.is_whole());
    let assembled = found.assembled.unwrap();
    assert_eq!(assembled.set_aside, std::slice::from_ref(&placed));
    assert_eq!(assembled.placed, std::slice::from_ref(&placed));
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), downloads);

    let done = repair(&t);
    assert!(done.stored[0].repaired && done.is_whole());
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), downloads + 1);
    let assembled = done.assembled.unwrap();
    let mut aside = placed.clone().into_os_string();
    aside.push(".changed");
    assert_eq!(assembled.set_aside, [PathBuf::from(aside)]);
    assert_eq!(assembled.placed, std::slice::from_ref(&placed));
    assert_eq!(fs::read(&placed).unwrap(), fs::read(store.path(&hash)).unwrap());
    assert!(repair(&t).all_good());
}

#[test]
fn what_can_not_be_had_again_is_said() {
    let (t, _server) = installed();
    let (hash, placed) = zoom(&t);
    damage(&t.launcher.store().path(&hash));
    fs::remove_file(&placed).unwrap();
    t.fake.now().versions.clear();
    let done = repair(&t);
    assert!(!done.stored[0].repaired);
    assert!(done.assembled.is_none(), "nothing is placed from a damaged file");
    assert!(!done.is_whole());
}

#[test]
fn the_games_files_are_read() {
    let (t, _server) = installed();
    let client = client_jar(&t);
    damage(&client);
    let found = report(&t);
    assert_eq!(found.damaged, std::slice::from_ref(&client));
    assert!(fs::read(&client).unwrap().iter().all(|&b| b == b'x'), "only reported");

    let done = repair(&t);
    assert_eq!(done.damaged, std::slice::from_ref(&client));
    assert_eq!(fs::read(&client).unwrap(), b"26.1");

    fs::remove_file(&client).unwrap();
    let done = repair(&t);
    assert_eq!(done.missing, std::slice::from_ref(&client));
    assert!(client.is_file());
}

#[test]
fn files_instances_share_are_read_once() {
    let (t, _server) = installed();
    damage(&client_jar(&t));
    let options = RepairOptions { report_only: true, ..RepairOptions::default() };
    assert_eq!(repair_with(&t, options.clone()).unwrap().damaged.len(), 1);
    // As for another instance in the same `sunset repair`.
    assert!(repair_with(&t, options).unwrap().damaged.is_empty());
}

#[test]
fn offline_the_rest_is_still_repaired() {
    let (t, server) = installed();
    let (hash, _) = zoom(&t);
    damage(&t.launcher.store().path(&hash));
    fs::remove_file(client_jar(&t)).unwrap();
    t.fake.now().offline = true;
    server.forget("/26.1/client.jar");
    let done = repair(&t);
    assert!(done.stored[0].repaired, "from where it was placed");
    assert!(done.game.is_some(), "the client jar can't be had");
    assert_eq!(done.missing, [client_jar(&t)]);
}

/// A pack with a jar to download, one of its own, and a config file.
fn with_pack() -> (Test, Server) {
    let (t, server) = (Test::new(&[]), Server::new());
    serve_games(&t, &server);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("zoom", 1, "26.1", &[]);
    let files = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::inside("mods/own.jar", jar("own", "1.0", &[])),
        InPack::inside("config/a.toml", "one"),
    ];
    now.add_pack("pack", 1, "26.1", files);
    drop(now);
    t.update().unwrap();
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.assemble(t.launcher.store()).unwrap();
    (t, server)
}

#[test]
fn a_packs_files_come_from_its_file_and_what_it_names() {
    let (t, _server) = with_pack();
    let lock = t.lock();
    let store = t.launcher.store();
    let config = lock.pack.as_ref().unwrap().files[0].hash;
    let jars: Vec<FileHash> =
        lock.mods.iter().filter(|m| m.group == Group::Pack).map(|m| m.file.unwrap()).collect();
    assert_eq!(jars.len(), 2);
    for hash in jars.iter().chain([&config]) {
        damage(&store.path(hash));
    }
    // Not where they were placed either.
    fs::remove_dir_all(t.instance.game().join("mods")).unwrap();

    let done = repair(&t);
    assert_eq!(done.stored.len(), 3);
    assert!(done.stored.iter().all(|f| f.repaired), "{:?}", done.stored);
    assert!(done.stored.contains(&StoredFile {
        of: Of::PackFile("config/a.toml".parse().unwrap()),
        hash: config,
        health: Health::Damaged,
        repaired: true,
    }));
    assert_eq!(done.assembled.unwrap().placed.len(), 2);
}
