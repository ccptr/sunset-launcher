// SPDX-License-Identifier: GPL-2.0-or-later
//! Mods and resource packs from CurseForge, which gives SHA-1s only, and whose
//! authors can keep other programs from downloading their files.

mod common;

use common::*;
use jiff::Timestamp;
use sunset_core::*;
use sunset_types::*;

fn cf(id: u32) -> ModKey {
    ModKey::CurseForge(id.to_string())
}

/// An instance with the CurseForge mods `mods` and resource packs `packs`,
/// where 26.1 is the newest game version.
fn with(mods: &[u32], packs: &[u32]) -> Test {
    let t = Test::new(&[]);
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim
        .edit(|spec| {
            spec.mods = mods.iter().map(|&id| ModSpec::new(cf(id))).collect();
            spec.resource_packs = packs.iter().map(|&id| ModSpec::new(cf(id))).collect();
        })
        .unwrap();
    t.fake.now().games = vec!["26.1"];
    t
}

fn bytes_of(t: &Test, name: &str) -> Vec<u8> {
    t.fake.now().files[&format!("https://example.com/{name}")].clone()
}

#[test]
fn files_are_checked_by_sha1_and_kept_by_sha512() {
    let t = with(&[100], &[200]);
    t.fake.now().add_curseforge(100, 1, "26.1", true, true);
    t.fake.now().add_curseforge(200, 1, "26.1", false, true);
    let changed = t.changed();
    let (jar, pack) = (bytes_of(&t, "cf100-1.jar"), bytes_of(&t, "cf200-1.zip"));
    let lock = &changed.change.lock;
    assert_eq!(active(lock), [("curseforge:100".into(), "100001".into())]);
    assert_eq!(lock.mods[0].file, Some(sha512(&jar)));
    // CurseForge has no version numbers: the jar's is used.
    assert_eq!(lock.mods[0].version_number.as_deref(), Some("1.0"));
    assert_eq!(lock.resource_packs[0].file, Some(sha512(&pack)));
    assert_eq!(lock.resource_packs[0].status, Status::Active);
    let mut checked = t.fake.now().sha1_checked.clone();
    checked.sort();
    let mut expected = vec![sha1(&jar), sha1(&pack)];
    expected.sort();
    assert_eq!(checked, expected);
    assert!(t.launcher.store().contains(&sha512(&jar)));

    // Found in the store by their SHA-1s from then on, and not downloaded again.
    let downloads = t.fake.downloads.load(std::sync::atomic::Ordering::Relaxed);
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(t.fake.downloads.load(std::sync::atomic::Ordering::Relaxed), downloads);

    t.fake.now().add_curseforge(100, 2, "26.1", true, true);
    let changed = t.changed();
    let jar = bytes_of(&t, "cf100-2.jar");
    assert_eq!(changed.change.lock.mods[0].file, Some(sha512(&jar)));
}

/// The page of `cf100-1`, which only a person can download.
fn page() -> ManualDownload {
    page_of("cf100-1.jar")
}

fn page_of(name: &str) -> ManualDownload {
    ManualDownload {
        name: name.into(),
        page: "https://www.curseforge.com/minecraft/x/cf100/download/1".into(),
    }
}

/// An instance with the mod `cf100`, or the resource pack, which only a person
/// can download.
fn by_hand(is_mod: bool) -> Test {
    let t = if is_mod { with(&[100], &[]) } else { with(&[], &[100]) };
    t.fake.now().add_curseforge(100, 1, "26.1", is_mod, false);
    t
}

fn downloads(t: &Test) -> usize {
    t.fake.downloads.load(std::sync::atomic::Ordering::Relaxed)
}

fn picked_up(events: &[EventKind]) -> Vec<(String, String, usize)> {
    let picked = events.iter().filter_map(|e| match e {
        EventKind::PickedUp { name, from, left } => {
            Some((name.clone(), from.file_name()?.to_str()?.to_owned(), *left))
        }
        _ => None,
    });
    picked.collect()
}

#[test]
fn files_already_downloaded_are_picked_up_without_asking() {
    for (is_mod, name) in [(true, "cf100-1.jar"), (false, "cf100-1.zip")] {
        let t = by_hand(is_mod);
        let bytes = bytes_of(&t, name);
        // Another of the same size isn't taken for it.
        let mut other = bytes.clone();
        other[0] ^= 1;
        std::fs::write(t.downloads().join("other"), &other).unwrap();
        std::fs::write(t.downloads().join("saved (1).jar"), &bytes).unwrap();
        let (updated, events) = t.update_answering(|q| panic!("{q:?}"));
        let Outcome::Changed(changed) = updated.unwrap().outcome else { panic!() };
        let lock = &changed.change.lock;
        let file = if is_mod { lock.mods[0].file } else { lock.resource_packs[0].file };
        assert_eq!(file, Some(sha512(&bytes)));
        assert_eq!(picked_up(&events), [(name.to_owned(), "saved (1).jar".to_owned(), 0)]);
        assert_eq!(downloads(&t), 0, "never downloaded");
        // Copied, not moved.
        assert!(t.downloads().join("saved (1).jar").exists());
        assert!(t.launcher.store().contains(&sha512(&bytes)));
        // Found in the store by its SHA-1 from then on.
        std::fs::remove_file(t.downloads().join("saved (1).jar")).unwrap();
        assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    }
}

#[test]
fn files_are_waited_for_and_picked_up_as_they_come() {
    let t = by_hand(true);
    let bytes = bytes_of(&t, "cf100-1.jar");
    let folder = t.downloads();
    // Kept until the update is over, so that it isn't stopped by being dropped.
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = asked.clone();
    let (updated, events) = t.update_answering(move |q| {
        let Question::Downloads(ask) = q else { panic!("{q:?}") };
        kept.lock().unwrap().push(ask.clone());
        let (folder, bytes) = (folder.clone(), bytes.clone());
        // As a browser does: written under another name, then renamed.
        std::thread::spawn(move || {
            let part = folder.join("cf100-1.jar.part");
            std::fs::write(&part, &bytes[..10]).unwrap();
            std::fs::write(&part, &bytes).unwrap();
            std::fs::rename(&part, folder.join("cf100-1.jar")).unwrap();
        });
    });
    let Outcome::Changed(changed) = updated.unwrap().outcome else { panic!() };
    assert_eq!(changed.change.lock.mods[0].file, Some(sha512(&bytes_of(&t, "cf100-1.jar"))));
    let asked: Vec<Wanted> = asked.lock().unwrap().iter().map(|a| a.about().clone()).collect();
    assert_eq!(asked, [Wanted { files: vec![page()], folder: t.downloads() }]);
    // From the `.part` file, if it was whole before it was renamed.
    let picked: Vec<_> =
        picked_up(&events).into_iter().map(|(name, _, left)| (name, left)).collect();
    assert_eq!(picked, [("cf100-1.jar".to_owned(), 0)]);
}

#[test]
fn stopping_the_wait_changes_nothing() {
    let t = by_hand(true);
    // Answered at once, or left unanswered.
    for answer in [true, false] {
        let (updated, _) = t.update_answering(move |q| {
            let Question::Downloads(ask) = q else { panic!("{q:?}") };
            if answer {
                ask.answer(());
            }
        });
        let Err(UpdateError::ManualDownloads(files)) = updated else { panic!("{updated:?}") };
        assert_eq!(files, [page()]);
        assert!(t.instance.lock().unwrap().is_none(), "nothing changed");
    }
    assert_eq!(downloads(&t), 0);
}

#[test]
fn cancelling_ends_the_wait() {
    let t = by_hand(true);
    let (asked, questions) = std::sync::mpsc::channel();
    let asked = std::sync::Mutex::new(asked);
    let job = t.launcher.update(t.id(), move |event| {
        if let EventKind::Question(question) = event.kind {
            // Kept, so that it isn't answered by being dropped.
            asked.lock().unwrap().send(question).unwrap();
        }
    });
    let question = questions.recv().unwrap();
    assert!(matches!(question, Question::Downloads(_)), "{question:?}");
    job.cancel();
    assert!(matches!(job.wait().unwrap(), Err(UpdateError::Cancelled)));
    drop(question);
    assert!(t.instance.lock().unwrap().is_none(), "nothing changed");
}

#[test]
fn without_a_folder_to_watch_nothing_is_waited_for() {
    let t = by_hand(false);
    std::fs::remove_dir(t.downloads()).unwrap();
    let (updated, _) = t.update_answering(|q| panic!("{q:?}"));
    let Err(UpdateError::Unwatched { folder, files, .. }) = updated else { panic!("{updated:?}") };
    assert_eq!(folder, Some(t.downloads()));
    assert_eq!(files, [page_of("cf100-1.zip")]);
    assert!(t.instance.lock().unwrap().is_none());
}

#[test]
fn without_a_key_curseforge_isnt_asked() {
    let t = with(&[100], &[]);
    t.fake.now().add_curseforge(100, 1, "26.1", true, true);
    t.fake.now().no_curseforge = true;
    let Err(UpdateError::NoKey(settings)) = t.update() else { panic!() };
    assert_eq!(settings, t.launcher.dirs().settings());
    assert!(t.instance.lock().unwrap().is_none());
}

#[test]
fn mods_are_listed_since_the_release_before_the_installed_one() {
    let t = with(&[100], &[200]);
    t.fake.now().games = vec!["26.2", "26.1", "26.0"];
    t.fake.now().add_curseforge(100, 1, "26.1", true, true);
    t.fake.now().add_curseforge(200, 1, "26.1", false, true);
    // Nothing installed yet: any version may be the one.
    let lock = t.changed().change.lock;
    assert_eq!(lock.game.version.as_str(), "26.1");
    assert_eq!(t.fake.now().since.get(&cf(100)), Some(&None));

    // 26.1 or newer from then on, so nothing from before 26.0 came out. The
    // version installed is older still, and is looked up by its id.
    let outcome = t.update().unwrap().outcome;
    assert!(matches!(outcome, Outcome::UpToDate { .. }), "{outcome:#?}");
    let since = t.fake.now().since.get(&cf(100)).copied().flatten();
    assert_eq!(since, Some(Timestamp::from_second(86_400).unwrap()));
    // A resource pack's old file may have been given a newer game version.
    assert_eq!(t.fake.now().since.get(&cf(200)), Some(&None));
    assert_eq!(active(&t.lock()), [("curseforge:100".into(), "100001".into())]);
}

/// The CurseForge pack 900 for 26.1, which names the mod 100, the resource pack
/// 200, the mod 300 that it can go without, and the world 400, and has a config
/// file and a jar of its own inside it.
fn with_curseforge_pack(side: Side) -> Test {
    let t = Test::new(&[]);
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.game.side = side).unwrap();
    drop(claim);
    t.follow(cf(900));
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add_curseforge(100, 1, "26.1", true, true);
    now.add_curseforge(200, 1, "26.1", false, true);
    now.add_curseforge(300, 1, "26.1", true, true);
    now.add_curseforge(400, 1, "26.1", false, true);
    now.curseforge_project("world", 400, Kind::Other);
    let own = jar("own", "1.0", &[]);
    let named = [(100, 1, true), (200, 1, true), (300, 1, false), (400, 1, true)];
    let inside: [(&str, &[u8]); 2] = [("config/a.toml", b"one"), ("mods/own.jar", &own)];
    now.add_curseforge_pack(900, 1, "26.1", &named, &inside);
    drop(now);
    t
}

/// Updates, turning `off` off when asked about optional files, and gives what
/// was asked about.
fn update_turning_off(t: &Test, off: &[&str]) -> (Result<Updated, UpdateError>, Vec<String>) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let off: Vec<String> = off.iter().map(|s| (*s).to_owned()).collect();
    let (result, _) = t.update_answering(move |q| match q {
        Question::Optional(ask) => {
            seen.lock().unwrap().extend(ask.about().iter().map(|o| o.id.clone()));
            ask.answer(off.clone());
        }
        q => panic!("{q:?}"),
    });
    let asked = asked.lock().unwrap().clone();
    (result, asked)
}

fn pack_mods(lock: &Lock) -> Vec<(String, Status)> {
    let mods = lock.mods.iter().filter(|m| m.group == Group::Pack);
    let mut found: Vec<_> = mods.map(|m| (m.mod_id.clone().unwrap(), m.status)).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn paths(lock: &Lock) -> Vec<String> {
    let mut paths: Vec<String> =
        lock.pack.as_ref().unwrap().files.iter().map(|f| f.path.to_string()).collect();
    paths.sort();
    paths
}

#[test]
fn a_curseforge_pack_installs_what_it_names() {
    let t = with_curseforge_pack(Side::Client);
    let (result, asked) = update_turning_off(&t, &[]);
    assert_eq!(asked, ["curseforge:300"]);
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.unsupported, ["cf400-1.zip"]);
    let lock = t.lock();
    assert_eq!(lock.game.version.as_str(), "26.1");
    assert_eq!(lock.pack.as_ref().unwrap().version_id, "900001".into());
    let active = Status::Active;
    let want = [("cf100".into(), active), ("cf300".into(), active), ("own".into(), active)];
    assert_eq!(pack_mods(&lock), want);
    let key_of =
        |id: &str| lock.mods.iter().find(|m| m.mod_id.as_deref() == Some(id)).unwrap().key.clone();
    assert_eq!(key_of("cf100"), cf(100));
    assert!(matches!(key_of("own"), ModKey::Local(_)));
    assert_eq!(paths(&lock), ["config/a.toml", "resourcepacks/cf200-1.zip"]);
    let game = t.instance.game();
    assert_eq!(std::fs::read(game.join("config/a.toml")).unwrap(), b"one");
    let pack = bytes_of(&t, "cf200-1.zip");
    assert_eq!(std::fs::read(game.join("resourcepacks/cf200-1.zip")).unwrap(), pack);
    let pack_file = sha1(&bytes_of(&t, "cf900-1.zip"));
    assert!(t.fake.now().sha1_checked.contains(&pack_file));

    // Everything is found by its SHA-1 from then on: nothing is downloaded,
    // and the pack's files are looked up in one request.
    let (downloaded, by_id) = (downloads(&t), t.fake.now().by_id);
    let outcome = t.update_answering(|q| panic!("{q:?}")).0.unwrap().outcome;
    assert!(matches!(outcome, Outcome::UpToDate { .. }), "{outcome:#?}");
    assert_eq!(downloads(&t), downloaded);
    assert_eq!(t.fake.now().by_id, by_id + 1);
}

#[test]
fn a_server_gets_no_resource_packs_or_client_mods_from_curseforge() {
    let t = with_curseforge_pack(Side::Server);
    let client_only = Sides { client: Support::Required, server: Support::Unsupported };
    t.fake.now().versions.get_mut(&cf(300)).unwrap()[0].version.sides = client_only;
    let (result, _) = update_turning_off(&t, &[]);
    result.unwrap();
    let lock = t.lock();
    // What a server leaves out isn't downloaded, so its jar isn't read.
    let status = |key: &ModKey| lock.mods.iter().find(|m| m.key == *key).unwrap().status;
    assert_eq!(status(&cf(300)), Status::OtherSide);
    assert_eq!(status(&cf(100)), Status::Active);
    assert_eq!(lock.mods.iter().filter(|m| m.group == Group::Pack).count(), 3);
    assert_eq!(paths(&lock), ["config/a.toml"]);
}

#[test]
fn what_is_turned_off_isnt_downloaded() {
    let t = with_curseforge_pack(Side::Client);
    let named = [(100, 1, true), (200, 1, false)];
    t.fake.now().packs.clear();
    t.fake.now().add_curseforge_pack(900, 1, "26.1", &named, &[]);
    let (result, asked) = update_turning_off(&t, &["resourcepacks/cf200-1.zip"]);
    assert_eq!(asked, ["resourcepacks/cf200-1.zip"]);
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.turned_off, ["resourcepacks/cf200-1.zip"]);
    assert!(paths(&t.lock()).is_empty());
    let pack = sha1(&bytes_of(&t, "cf200-1.zip"));
    assert!(!t.fake.now().sha1_checked.contains(&pack), "never downloaded");
    assert!(!t.instance.game().join("resourcepacks/cf200-1.zip").exists());
}

#[test]
fn a_curseforge_packs_mod_only_a_person_can_download_is_picked_up() {
    let t = Test::new(&[]);
    t.follow(cf(900));
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add_curseforge(100, 1, "26.1", true, false);
    now.add_curseforge_pack(900, 1, "26.1", &[(100, 1, true)], &[]);
    drop(now);
    let bytes = bytes_of(&t, "cf100-1.jar");
    std::fs::write(t.downloads().join("cf100-1.jar"), &bytes).unwrap();
    let (updated, events) = t.update_answering(|q| panic!("{q:?}"));
    updated.unwrap();
    assert_eq!(picked_up(&events), [("cf100-1.jar".to_owned(), "cf100-1.jar".to_owned(), 0)]);
    let lock = t.lock();
    assert_eq!(lock.mods[0].file, Some(sha512(&bytes)));
    assert_eq!(lock.mods[0].group, Group::Pack);
}

#[test]
fn a_pack_naming_a_file_curseforge_lacks_isnt_installed() {
    let t = Test::new(&[]);
    t.follow(cf(900));
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add_curseforge_pack(900, 1, "26.1", &[(100, 1, true)], &[]);
    drop(now);
    let (updated, events) = t.update_answering(|q| panic!("{q:?}"));
    let outcome = updated.unwrap().outcome;
    assert!(matches!(outcome, Outcome::Blocked(_)), "{outcome:#?}");
    let unreadable: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            EventKind::UnreadablePack(u) => Some(u.why.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        unreadable,
        ["CurseForge no longer has the file 100001 of curseforge:100 that it names"]
    );
}

#[test]
fn a_curseforge_packs_optional_files_can_be_chosen_again() {
    let t = with_curseforge_pack(Side::Client);
    update_turning_off(&t, &["curseforge:300"]).0.unwrap();
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = asked.clone();
    let job = t.launcher.choose_optional(t.id(), move |event| {
        if let EventKind::Question(Question::Optional(ask)) = event.kind {
            seen.lock().unwrap().extend(ask.about().iter().map(|o| (o.id.clone(), o.on)));
            ask.answer(Vec::new());
        }
    });
    let chosen = job.wait().unwrap().unwrap();
    assert_eq!(chosen, Chosen::Done { on: 1, of: 1, changed: true });
    assert_eq!(*asked.lock().unwrap(), [("curseforge:300".to_owned(), false)]);
}
