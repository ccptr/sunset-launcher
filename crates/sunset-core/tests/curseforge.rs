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

#[test]
fn files_only_a_person_can_download_stop_the_update() {
    for (mods, packs, name) in [(&[100][..], &[][..], "cf100-1.jar"), (&[], &[100], "cf100-1.zip")]
    {
        let t = with(mods, packs);
        t.fake.now().add_curseforge(100, 1, "26.1", !mods.is_empty(), false);
        let Err(UpdateError::ManualDownloads(files)) = t.update() else { panic!() };
        let expected = ManualDownload {
            name: name.into(),
            page: "https://www.curseforge.com/minecraft/x/cf100/download/1".into(),
        };
        assert_eq!(files, [expected]);
        assert!(t.instance.lock().unwrap().is_none(), "nothing changed");
        assert_eq!(t.fake.downloads.load(std::sync::atomic::Ordering::Relaxed), 0);
    }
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
