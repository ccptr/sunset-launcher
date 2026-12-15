// SPDX-License-Identifier: GPL-2.0-or-later
//! Updates of instances with a pack, with packs that are made up.

mod common;

use std::fs;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use common::*;
use sunset_core::*;
use sunset_types::*;

/// Lib and zoom on the platform, and a pack for 26.1 with zoom, lib and a jar of
/// its own, a config file, and a readme in `mods/`.
fn with_pack(more: Vec<InPack>) -> Test {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    let mut files = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::listed("mods/lib-1.jar", now.jar_of("lib-1")),
        InPack::inside("mods/own.jar", jar("own", "1.0", &[])),
        InPack::inside("mods/readme.txt", "hello"),
        InPack::inside("config/a.toml", "one"),
    ];
    files.extend(more);
    now.add_pack("pack", 1, "26.1", files);
    drop(now);
    t
}

fn pack_mods(lock: &Lock) -> Vec<(String, Status)> {
    let mods = lock.mods.iter().filter(|m| m.group == Group::Pack);
    let mut found: Vec<_> = mods.map(|m| (m.mod_id.clone().unwrap(), m.status)).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn paths(lock: &Lock) -> Vec<String> {
    lock.pack.as_ref().unwrap().files.iter().map(|f| f.path.to_string()).collect()
}

/// Updates, answering the question about optional files by turning `off` off,
/// and gives what it asked about.
fn update_turning_off(t: &Test, off: &[&str]) -> (Outcome, Vec<String>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let off: Vec<String> = off.iter().map(|s| (*s).to_owned()).collect();
    let (result, _) = t.update_answering(move |q| {
        if let Question::Optional(ask) = q {
            seen.lock().unwrap().extend(ask.about().iter().map(|o| o.id.clone()));
            ask.answer(off.clone());
        }
    });
    let asked = asked.lock().unwrap().clone();
    (result.unwrap().outcome, asked)
}

#[test]
fn a_pack_installs_its_mods_and_files() {
    let t = with_pack(Vec::new());
    let (result, _) = t.update_answering(|q| panic!("nothing to ask: {q:?}"));
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.left_out, ["mods/readme.txt"]);
    let lock = t.lock();
    assert_eq!(lock.game.version, "26.1".into());
    assert_eq!(lock.pack.as_ref().unwrap().version_id, "pack-1".into());
    let active = Status::Active;
    let want = [("lib".into(), active), ("own".into(), active), ("zoom".into(), active)];
    assert_eq!(pack_mods(&lock), want);
    // The platform's jars are known as its; the pack's own by its hash.
    let key_of =
        |id: &str| &lock.mods.iter().find(|m| m.mod_id.as_deref() == Some(id)).unwrap().key;
    assert_eq!(key_of("zoom"), &key("zoom"));
    assert!(matches!(key_of("own"), ModKey::Local(_)));
    assert_eq!(paths(&lock), ["config/a.toml"]);
    assert_eq!(fs::read(t.instance.game().join("config/a.toml")).unwrap(), b"one");
    // The pack's mods aren't asked about on the platform.
    t.fake.now().failing = Some(key("zoom"));
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
}

/// A jar the pack brings that only CurseForge has, and whose author lets only
/// people download it.
#[test]
fn a_packs_own_jar_curseforge_has_is_known_as_its() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add_curseforge(7, 1, "26.1", true, false);
    let bytes = now.files["https://example.com/cf7-1.jar"].clone();
    now.add_pack("pack", 1, "26.1", vec![InPack::inside("mods/cf7-1.jar", bytes)]);
    drop(now);
    let (result, _) = t.update_answering(|q| panic!("nothing to ask: {q:?}"));
    result.unwrap();
    let lock = t.lock();
    let cf7 = lock.mods.iter().find(|m| m.mod_id.as_deref() == Some("cf7")).unwrap();
    assert_eq!(cf7.key, ModKey::CurseForge("7".into()));
    assert_eq!(cf7.status, Status::Active);
}

#[test]
fn a_server_gets_the_packs_server_files() {
    let t = with_pack(vec![
        InPack::client_only("mods/hud-1.jar", jar("hud", "1.0", &[])),
        InPack::client_only("config/hud.toml", "hud"),
        InPack::for_server("config/a.toml", "server"),
        InPack::for_server("server.properties", "motd=hi"),
        InPack::for_server("eula.txt", "eula=true"),
    ]);
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.game.side = Side::Server).unwrap();
    drop(claim);
    let changed = t.changed();
    assert_eq!(changed.left_out, ["mods/readme.txt", "eula.txt"]);
    let lock = t.lock();
    let active = Status::Active;
    let want = [("lib".into(), active), ("own".into(), active), ("zoom".into(), active)];
    assert_eq!(pack_mods(&lock), want);
    assert_eq!(paths(&lock), ["config/a.toml", "server.properties"]);
    let game = t.instance.game();
    assert_eq!(fs::read(game.join("config/a.toml")).unwrap(), b"server");
    assert!(!game.join("eula.txt").exists());
}

#[test]
fn what_a_packs_mods_require_and_it_lacks_is_added() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    let zoom = InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1"));
    now.add_pack("pack", 1, "26.1", vec![zoom]);
    drop(now);
    t.changed();
    let lock = t.lock();
    let active = Status::Active;
    assert_eq!(pack_mods(&lock), [("lib".into(), active), ("zoom".into(), active)]);
}

#[test]
fn a_new_pack_version_replaces_its_files() {
    let t = with_pack(Vec::new());
    t.changed();
    let mut now = t.fake.now();
    let files = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::listed("mods/lib-1.jar", now.jar_of("lib-1")),
        InPack::inside("config/a.toml", "two"),
    ];
    now.add_pack("pack", 2, "26.1", files);
    drop(now);
    let changed = t.changed();
    assert!(changed.left_out.is_empty());
    let lock = t.lock();
    assert_eq!(lock.pack.as_ref().unwrap().version_id, "pack-2".into());
    let active = Status::Active;
    assert_eq!(pack_mods(&lock), [("lib".into(), active), ("zoom".into(), active)]);
    assert_eq!(fs::read(t.instance.game().join("config/a.toml")).unwrap(), b"two");
}

#[test]
fn optional_files_are_asked_about_once() {
    let x = InPack::optional("resourcepacks/x.zip", "x");
    let t = with_pack(vec![x]);
    let (outcome, asked) = update_turning_off(&t, &["resourcepacks/x.zip"]);
    let Outcome::Changed(changed) = outcome else { panic!("{outcome:?}") };
    assert_eq!(asked, ["resourcepacks/x.zip"]);
    assert_eq!(changed.turned_off, ["resourcepacks/x.zip"]);
    assert_eq!(paths(&t.lock()), ["config/a.toml"]);
    let spec = t.instance.spec().unwrap();
    assert_eq!(spec.pack.unwrap().disabled, ["resourcepacks/x.zip"]);
    assert!(!t.instance.game().join("resourcepacks/x.zip").exists());

    // The next version adds an optional mod: only it is asked about, and kept.
    let mut now = t.fake.now();
    now.add("extra", 1, "26.1", &[]);
    let files = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::listed("mods/lib-1.jar", now.jar_of("lib-1")),
        InPack::optional("mods/extra-1.jar", now.jar_of("extra-1")),
        InPack::optional("resourcepacks/x.zip", "x"),
    ];
    now.add_pack("pack", 2, "26.1", files);
    drop(now);
    let (outcome, asked) = update_turning_off(&t, &[]);
    assert!(matches!(outcome, Outcome::Changed(_)), "{outcome:?}");
    assert_eq!(asked, ["modrinth:extra"]);
    let lock = t.lock();
    let active = Status::Active;
    let want = [("extra".into(), active), ("lib".into(), active), ("zoom".into(), active)];
    assert_eq!(pack_mods(&lock), want);
    assert!(paths(&lock).is_empty());
}

#[test]
fn turning_off_an_optional_mod_disables_it() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("zoom", 1, "26.1", &[]);
    let zoom = InPack::optional("mods/zoom-1.jar", now.jar_of("zoom-1"));
    now.add_pack("pack", 1, "26.1", vec![zoom]);
    drop(now);
    let (outcome, _) = update_turning_off(&t, &["modrinth:zoom"]);
    assert!(matches!(outcome, Outcome::Changed(_)), "{outcome:?}");
    assert_eq!(pack_mods(&t.lock()), [("zoom".into(), Status::Disabled)]);
}

#[test]
fn an_unanswered_question_about_optional_files_changes_nothing() {
    let t = with_pack(vec![InPack::optional("resourcepacks/x.zip", "x")]);
    assert!(matches!(t.update().unwrap().outcome, Outcome::Unanswered));
    assert!(t.instance.lock().unwrap().is_none());
    assert!(t.instance.spec().unwrap().pack.unwrap().disabled.is_empty());
}

#[test]
fn turning_a_file_off_again_is_kept() {
    let t = with_pack(vec![InPack::optional("resourcepacks/x.zip", "x")]);
    update_turning_off(&t, &["resourcepacks/x.zip"]);
    // The user turns it back on, and when asked, off again.
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.pack.as_mut().unwrap().disabled.clear()).unwrap();
    drop(claim);
    let (outcome, asked) = update_turning_off(&t, &["resourcepacks/x.zip"]);
    assert!(matches!(outcome, Outcome::UpToDate { .. }), "{outcome:?}");
    assert_eq!(asked, ["resourcepacks/x.zip"]);
    let spec = t.instance.spec().unwrap();
    assert_eq!(spec.pack.unwrap().disabled, ["resourcepacks/x.zip"]);
}

#[test]
fn a_pack_read_before_isnt_downloaded_or_read_again() {
    let t = with_pack(Vec::new());
    t.changed();
    let downloads = t.fake.downloads.load(Ordering::Relaxed);
    let file = t.fake.now().packs[&key("pack")][0].file.sha512().unwrap();
    fs::remove_file(t.launcher.store().path(&file)).unwrap();
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), downloads);
    assert!(!t.launcher.store().contains(&file));
}

fn unreadable(events: &[EventKind]) -> Vec<String> {
    let found = events.iter().filter_map(|e| match e {
        EventKind::UnreadablePack(u) => Some(format!("{} {}", u.pack, u.version)),
        _ => None,
    });
    found.collect()
}

#[test]
fn a_pack_version_that_cant_be_read_is_passed_over() {
    let t = with_pack(Vec::new());
    t.fake.now().add_pack_file("pack", 2, "26.1", b"not a pack".to_vec());
    // A new instance gets the one before.
    let (result, events) = t.update_answering(|_| {});
    assert!(matches!(result.unwrap().outcome, Outcome::Changed(_)));
    assert_eq!(unreadable(&events), ["modrinth:pack 2.0"]);
    assert_eq!(t.lock().pack.unwrap().version_id, "pack-1".into());

    // Each update says so again, without downloading it again.
    let downloads = t.fake.downloads.load(Ordering::Relaxed);
    let (result, events) = t.update_answering(|_| {});
    assert!(matches!(result.unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(unreadable(&events), ["modrinth:pack 2.0"]);
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), downloads);
}

#[test]
fn a_pack_version_no_longer_listed_stays() {
    let t = with_pack(Vec::new());
    t.changed();
    let mut now = t.fake.now();
    let gone = now.packs.remove(&key("pack")).unwrap();
    now.packs.insert(key("pack"), Vec::new());
    now.unlisted_packs.extend(gone);
    drop(now);
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(t.lock().pack.unwrap().status, PackStatus::Active);
}

/// Chooses the pack's optional files again, turning `off` off, and gives what
/// it asked about, with whether each was on.
fn choose_turning_off(t: &Test, off: &[&str]) -> (Chosen, Vec<(String, bool)>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let off: Vec<String> = off.iter().map(|s| (*s).to_owned()).collect();
    let job = t.launcher.choose_optional(t.id(), move |event| {
        if let EventKind::Question(Question::Optional(ask)) = event.kind {
            seen.lock().unwrap().extend(ask.about().iter().map(|o| (o.id.clone(), o.on)));
            ask.answer(off.clone());
        }
    });
    let chosen = job.wait().unwrap().unwrap();
    let asked = asked.lock().unwrap().clone();
    (chosen, asked)
}

#[test]
fn optional_files_can_be_chosen_again() {
    let x = InPack::optional("resourcepacks/x.zip", "x");
    let y = InPack::optional("resourcepacks/y.zip", "y");
    let t = with_pack(vec![x, y]);
    let not_installed = t.launcher.choose_optional(t.id(), |_| {}).wait().unwrap();
    assert!(matches!(not_installed, Err(PackError::NotInstalled)), "{not_installed:?}");
    update_turning_off(&t, &["resourcepacks/x.zip"]);

    // Asked about all of them, as they are; y is turned off too.
    let (chosen, asked) = choose_turning_off(&t, &["resourcepacks/x.zip", "resourcepacks/y.zip"]);
    let x = ("resourcepacks/x.zip".to_owned(), false);
    let y = ("resourcepacks/y.zip".to_owned(), true);
    assert_eq!(asked, [x, y]);
    assert_eq!(chosen, Chosen::Done { on: 0, of: 2, changed: true });
    let disabled = |t: &Test| t.instance.spec().unwrap().pack.unwrap().disabled;
    assert_eq!(disabled(&t), ["resourcepacks/x.zip", "resourcepacks/y.zip"]);

    // The same answer changes nothing; then x is turned on again.
    let (chosen, _) = choose_turning_off(&t, &["resourcepacks/x.zip", "resourcepacks/y.zip"]);
    assert_eq!(chosen, Chosen::Done { on: 0, of: 2, changed: false });
    let (chosen, _) = choose_turning_off(&t, &["resourcepacks/y.zip"]);
    assert_eq!(chosen, Chosen::Done { on: 1, of: 2, changed: true });
    assert_eq!(disabled(&t), ["resourcepacks/y.zip"]);
    let enabled = |t: &Test| t.instance.spec().unwrap().pack.unwrap().enabled;
    assert_eq!(enabled(&t), ["resourcepacks/x.zip"]);
    // The next update installs it without asking again.
    let (outcome, asked) = update_turning_off(&t, &[]);
    assert!(matches!(outcome, Outcome::Changed(_)), "{outcome:?}");
    assert!(asked.is_empty(), "{asked:?}");
    assert!(t.instance.game().join("resourcepacks/x.zip").exists());

    // Turned off again, it isn't on either list twice.
    choose_turning_off(&t, &["resourcepacks/x.zip", "resourcepacks/y.zip"]);
    assert!(enabled(&t).is_empty());
    choose_turning_off(&t, &["resourcepacks/y.zip"]);
    assert_eq!(enabled(&t), ["resourcepacks/x.zip"]);
    assert_eq!(disabled(&t), ["resourcepacks/y.zip"]);

    // Unanswered, nothing changes.
    let unanswered = t.launcher.choose_optional(t.id(), |_| {}).wait().unwrap().unwrap();
    assert_eq!(unanswered, Chosen::Unanswered);
    assert_eq!(disabled(&t), ["resourcepacks/y.zip"]);
}

#[test]
fn a_pack_without_optional_files_has_nothing_to_choose() {
    let t = with_pack(Vec::new());
    t.changed();
    let (chosen, asked) = choose_turning_off(&t, &[]);
    assert_eq!(chosen, Chosen::NoneOptional);
    assert!(asked.is_empty());
}

#[test]
fn removing_the_pack_keeps_the_game_version() {
    let t = with_pack(Vec::new());
    t.changed();
    let removed = t.launcher.remove_pack(t.id(), |_| {}).wait().unwrap().unwrap().unwrap();
    assert_eq!(removed.key, key("pack"));
    assert_eq!(removed.pinned, Some(Some("26.1".into())));
    let spec = t.instance.spec().unwrap();
    assert!(spec.pack.is_none());
    assert_eq!((spec.game.policy, spec.game.version), (GamePolicy::Exact, Some("26.1".into())));
    // Its files go with the next update.
    t.changed();
    let lock = t.lock();
    assert!(lock.pack.is_none());
    assert!(pack_mods(&lock).is_empty());
    assert!(!t.instance.game().join("config/a.toml").exists());
    let again = t.launcher.remove_pack(t.id(), |_| {}).wait().unwrap().unwrap();
    assert_eq!(again, None);
}
