// SPDX-License-Identifier: GPL-2.0-or-later
//! Marking mods, and the pack, as droppable or required.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::*;

impl Test {
    fn mark(&self, wanted: &[&str], droppable: Droppable) -> Result<Vec<Marked>, MarkError> {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        self.launcher.mark(self.id(), wanted, droppable, |_| {}).wait().unwrap()
    }
}

/// Name, and what it was and is.
fn said(marked: &[Marked]) -> Vec<(&str, Droppable, Droppable)> {
    marked.iter().map(|m| (m.name.as_str(), m.was, m.now)).collect()
}

#[test]
fn a_required_mod_keeps_the_game_where_it_runs() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    let marked = t.mark(&["zoom"], Droppable::No).unwrap();
    assert_eq!(said(&marked), [("zoom-1.jar", Droppable::Auto, Droppable::No)]);
    assert_eq!(marked[0].content, Content::Mod);
    assert_eq!(t.instance.spec().unwrap().mods[0].droppable, Droppable::No);
    let again = t.mark(&["zoom-1.jar"], Droppable::No).unwrap();
    assert_eq!(said(&again), [("zoom-1.jar", Droppable::No, Droppable::No)]);

    // A new version that zoom has none for.
    t.fake.now().offline = false;
    t.fake.now().games = vec!["26.2", "26.1"];
    t.update().unwrap();
    assert_eq!(t.lock().game.version, "26.1".into());

    t.mark(&["modrinth:zoom"], Droppable::Yes).unwrap();
    t.changed();
    let lock = t.lock();
    assert_eq!(lock.game.version, "26.2".into());
    let zoom = lock.mods.iter().find(|m| m.key.to_string() == "modrinth:zoom").unwrap();
    assert_eq!(zoom.status, Status::Suspended);

    let back = t.mark(&["zoom"], Droppable::Auto).unwrap();
    assert_eq!(said(&back), [("zoom-1.jar", Droppable::Yes, Droppable::Auto)]);
}

#[test]
fn what_cant_be_marked_marks_nothing() {
    let t = on_26_1();
    t.changed();
    t.fake.now().offline = true;
    let error = t.mark(&["zoom", "lib"], Droppable::No).unwrap_err();
    assert!(matches!(&error, MarkError::Dependency(name) if name == "lib-1.jar"), "{error:?}");
    assert_eq!(t.instance.spec().unwrap().mods[0].droppable, Droppable::Auto);

    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|s| s.resource_packs.push(ModSpec::new(key("faithful")))).unwrap();
    drop(claim);
    let error = t.mark(&["modrinth:faithful"], Droppable::No).unwrap_err();
    assert!(matches!(error, MarkError::NotAMod(_)), "{error:?}");

    t.fake.now().offline = false;
    t.fake.now().project("sodium", Kind::Mod);
    let error = t.mark(&["sodium"], Droppable::No).unwrap_err();
    assert!(matches!(&error, MarkError::NotThere(title) if title == "The sodium"), "{error:?}");
}

#[test]
fn the_pack_is_marked_as_a_whole() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    {
        let mut now = t.fake.now();
        now.games = vec!["26.1"];
        now.add("zoom", 1, "26.1", &[]);
        let files = vec![InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1"))];
        now.add_pack("pack", 1, "26.1", files);
    }
    t.changed();
    let error = t.mark(&["zoom"], Droppable::No).unwrap_err();
    assert!(matches!(&error, MarkError::InPack(name) if name == "zoom-1.jar"), "{error:?}");

    let marked = t.mark(&["mr:pack"], Droppable::No).unwrap();
    assert_eq!(marked[0].content, Content::Pack);
    assert_eq!(t.instance.spec().unwrap().pack.unwrap().droppable, Droppable::No);
}
