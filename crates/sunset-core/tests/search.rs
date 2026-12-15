// SPDX-License-Identifier: GPL-2.0-or-later
//! Searching the platforms.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::*;

fn search(t: &Test, query: &str, kind: Kind, fits: bool) -> Searched {
    let options = SearchOptions {
        query: query.to_owned(),
        kind,
        on: vec![Source::Modrinth, Source::CurseForge],
        fits: fits.then(|| t.id()),
        limit: 10,
    };
    t.launcher.search(options, |_| {}).wait().unwrap().unwrap()
}

fn titles(searched: &Searched, on: usize) -> Vec<String> {
    let found = searched.found[on].1.as_ref().unwrap();
    found.hits.iter().map(|h| h.project.title.clone()).collect()
}

#[test]
fn each_platform_is_searched() {
    let t = Test::new(&[]);
    let mut now = t.fake.now();
    now.project("sodium", Kind::Mod);
    now.project("sodium-extra", Kind::Mod);
    now.project("fresh", Kind::ResourcePack);
    now.curseforge_project("sodium", 394468, Kind::Mod);
    drop(now);
    let searched = search(&t, "Sodium", Kind::Other, false);
    assert_eq!(searched.found[0].0, Source::Modrinth);
    assert_eq!(titles(&searched, 0), ["The sodium", "The sodium-extra"]);
    assert_eq!(titles(&searched, 1), ["The sodium"]);
    assert_eq!((searched.game, searched.loader), (None, None));
    assert!(titles(&search(&t, "sodium", Kind::ResourcePack, false), 0).is_empty());

    // Without a key, CurseForge can't be asked, but Modrinth still is.
    t.fake.now().no_curseforge = true;
    let searched = search(&t, "fresh", Kind::Other, false);
    assert_eq!(titles(&searched, 0), ["The fresh"]);
    assert!(matches!(searched.found[1].1, Err(SearchError::NoKey(_))));
}

#[test]
fn what_fits_an_instance_is_its_game_and_loader() {
    let t = on_26_1();
    // Before it's installed, a game version that isn't pinned isn't known.
    let searched = search(&t, "x", Kind::Mod, true);
    assert_eq!((searched.game, searched.loader), (None, Some(Loader::Fabric)));
    t.changed();
    let searched = search(&t, "x", Kind::Mod, true);
    assert_eq!((searched.game, searched.loader), (Some("26.1".into()), Some(Loader::Fabric)));
    // Resource packs don't run on a loader.
    let searched = search(&t, "x", Kind::ResourcePack, true);
    assert_eq!((searched.game, searched.loader), (Some("26.1".into()), None));
}
