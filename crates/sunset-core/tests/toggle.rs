// SPDX-License-Identifier: GPL-2.0-or-later
//! Turning mods off and on again, the user's and the pack's.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::*;

impl Test {
    fn toggle(&self, wanted: &[&str], on: bool) -> Result<Vec<Toggled>, ToggleError> {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        self.launcher.set_enabled(self.id(), wanted, on, |_| {}).wait().unwrap()
    }

    fn status(&self, key: &str) -> Status {
        let lock = self.lock();
        lock.mods.iter().find(|m| m.key.to_string() == key).unwrap().status
    }
}

/// Name, whether it's the pack's, and whether it was already so.
fn said(toggled: &[Toggled]) -> Vec<(&str, bool, bool)> {
    toggled.iter().map(|t| (t.name.as_str(), t.in_pack, t.already)).collect()
}

#[test]
fn a_users_mod_goes_off_and_on() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    let toggled = t.toggle(&["zoom"], false).unwrap();
    assert_eq!(said(&toggled), [("zoom-1.jar", false, false)]);
    assert_eq!(toggled[0].content, Content::Mod);
    assert!(!t.instance.spec().unwrap().mods[0].enabled);
    let again = t.toggle(&["zoom-1.jar"], false).unwrap();
    assert_eq!(said(&again), [("zoom-1.jar", false, true)]);

    t.fake.now().offline = false;
    t.changed();
    assert_eq!(t.status("modrinth:zoom"), Status::Disabled);

    let toggled = t.toggle(&["modrinth:zoom"], true).unwrap();
    assert_eq!(said(&toggled), [("zoom-1.jar", false, false)]);
    t.changed();
    assert_eq!(t.status("modrinth:zoom"), Status::Active);
}

#[test]
fn a_dependency_cant_be_and_then_nothing_is() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    let error = t.toggle(&["zoom", "lib"], false).unwrap_err();
    assert!(matches!(&error, ToggleError::Dependency(name) if name == "lib-1.jar"), "{error:?}");
    assert!(t.instance.spec().unwrap().mods[0].enabled);
    // What isn't in the instance can't be looked up offline.
    assert!(matches!(t.toggle(&["sodium"], false), Err(ToggleError::Net(_))));
    t.fake.now().offline = false;
    t.fake.now().project("sodium", Kind::Mod);
    let error = t.toggle(&["sodium"], false).unwrap_err();
    assert!(matches!(&error, ToggleError::NotThere(title) if title == "The sodium"), "{error:?}");
}

/// Lib and zoom in a pack for 26.1, which the game version follows.
fn with_pack() -> Test {
    pack_in(Test::new(&[]))
}

fn pack_in(t: Test) -> Test {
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
fn the_packs_own_mods_go_off_and_on() {
    let t = with_pack();
    t.changed();
    let pack = |t: &Test| t.instance.spec().unwrap().pack.unwrap();
    let toggled = t.toggle(&["zoom"], false).unwrap();
    assert_eq!(said(&toggled), [("zoom-1.jar", true, false)]);
    assert_eq!(pack(&t).disabled, ["modrinth:zoom"]);
    t.changed();
    assert_eq!(t.status("modrinth:zoom"), Status::Disabled);

    // Turned off by its mod id, as one could write it, it's still turned on.
    t.instance
        .claim(t.launcher.store())
        .unwrap()
        .edit(|s| {
            s.pack.as_mut().unwrap().disabled = vec!["zoom".into()];
        })
        .unwrap();
    let toggled = t.toggle(&["zoom-1.jar"], true).unwrap();
    assert_eq!(said(&toggled), [("zoom-1.jar", true, false)]);
    assert!(pack(&t).disabled.is_empty());
    t.changed();
    assert_eq!(t.status("modrinth:zoom"), Status::Active);

    let error = t.toggle(&["mr:pack"], false).unwrap_err();
    assert!(matches!(error, ToggleError::IsPack(_)), "{error:?}");
}

#[test]
fn every_copy_of_a_mod_goes() {
    let t = pack_in(Test::new(&["zoom"]));
    t.changed();
    assert_eq!(t.lock().mods.iter().filter(|m| m.key.to_string() == "modrinth:zoom").count(), 2);
    let toggled = t.toggle(&["zoom"], false).unwrap();
    let both = [("zoom-1.jar", false, false), ("zoom-1.jar", true, false)];
    assert_eq!(said(&toggled), both);
    let spec = t.instance.spec().unwrap();
    assert!(!spec.mods[0].enabled);
    assert_eq!(spec.pack.unwrap().disabled, ["modrinth:zoom"]);
}
