// SPDX-License-Identifier: GPL-2.0-or-later
//! Taking projects out of `instance.toml`.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::*;

impl Test {
    fn remove(&self, wanted: &[&str]) -> Result<Vec<Taken>, RemoveError> {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        self.launcher.remove(self.id(), wanted, |_| {}).wait().unwrap()
    }

    fn add(&self, wanted: &[&str]) -> Vec<Added> {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        self.launcher.add(self.id(), wanted, |_| {}).wait().unwrap().unwrap()
    }

    fn mods(&self) -> Vec<String> {
        self.instance.spec().unwrap().mods.iter().map(|m| m.key.to_string()).collect()
    }
}

fn names(taken: &[Taken]) -> Vec<(&str, Content)> {
    taken.iter().map(|t| (t.name.as_str(), t.content)).collect()
}

#[test]
fn what_isnt_installed_is_looked_up() {
    let t = Test::new(&[]);
    let mut now = t.fake.now();
    now.project("sodium", Kind::Mod);
    now.project("fresh", Kind::ResourcePack);
    drop(now);
    t.add(&["sodium", "fresh"]);
    let taken = t.remove(&["https://modrinth.com/mod/sodium", "fresh"]).unwrap();
    assert_eq!(names(&taken), [("The sodium", Content::Mod), ("The fresh", Content::ResourcePack)]);
    let spec = t.instance.spec().unwrap();
    assert!(spec.mods.is_empty() && spec.resource_packs.is_empty());
    let error = t.remove(&["sodium"]).unwrap_err();
    assert!(matches!(&error, RemoveError::NotThere(title) if title == "The sodium"), "{error:?}");
    let error = t.remove(&["nothing"]).unwrap_err();
    assert!(matches!(&error, RemoveError::NotThere(query) if query == "nothing"), "{error:?}");
}

#[test]
fn what_is_installed_is_found_offline() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    // By its mod id.
    let taken = t.remove(&["zoom"]).unwrap();
    assert_eq!(names(&taken), [("zoom-1.jar", Content::Mod)]);
    assert!(t.mods().is_empty());
    // Its files go with the next update, and so does what only it needed.
    t.fake.now().offline = false;
    t.changed();
    assert!(t.lock().mods.is_empty());
    assert!(!t.instance.game().join("mods/zoom-1.jar").exists());
}

#[test]
fn by_key_or_file_name_too_and_all_or_nothing() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    // Lib is there only for zoom.
    let error = t.remove(&["zoom-1.jar", "lib"]).unwrap_err();
    assert!(matches!(&error, RemoveError::Dependency(name) if name == "lib-1.jar"), "{error:?}");
    assert_eq!(t.mods(), ["modrinth:zoom"]);
    // Asked offline, what isn't in the instance can't be looked up.
    assert!(matches!(t.remove(&["sodium"]), Err(RemoveError::Net(_))));
    let taken = t.remove(&["zoom-1.jar", "modrinth:zoom"]).unwrap();
    assert_eq!(names(&taken), [("zoom-1.jar", Content::Mod)], "named twice, taken once");
}

/// Lib and zoom in a pack for 26.1, which the game version follows.
fn with_pack() -> Test {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    let files = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::listed("mods/lib-1.jar", now.jar_of("lib-1")),
    ];
    now.add_pack("pack", 1, "26.1", files);
    drop(now);
    t
}

#[test]
fn the_packs_mods_stay_but_the_pack_can_go() {
    let t = with_pack();
    t.changed();
    let error = t.remove(&["zoom"]).unwrap_err();
    assert!(matches!(&error, RemoveError::InPack(name) if name == "zoom-1.jar"), "{error:?}");
    let taken = t.remove(&["mr:pack"]).unwrap();
    assert_eq!(names(&taken), [("modrinth:pack", Content::Pack)]);
    let removed = taken[0].pack.as_ref().unwrap();
    assert_eq!(removed.pinned, Some(Some("26.1".into())));
    let spec = t.instance.spec().unwrap();
    assert!(spec.pack.is_none());
    assert_eq!((spec.game.policy, spec.game.version), (GamePolicy::Exact, Some("26.1".into())));
}
