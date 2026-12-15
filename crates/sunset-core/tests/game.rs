// SPDX-License-Identifier: GPL-2.0-or-later
//! Changing which Minecraft version an instance plays.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::GamePolicy;

impl Test {
    fn set_game(&self, choice: GameChoice) -> Result<GameSet, SetGameError> {
        self.launcher.set_game(self.id(), choice, |_| {}).wait().unwrap()
    }
}

#[test]
fn an_older_version_is_said_and_installed() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.changed();
    t.world("old");
    assert_eq!(t.lock().game.version, "26.2".into());

    let set = t.set_game(GameChoice::Exact("26.1".into())).unwrap();
    assert!(set.changed() && set.older && !set.snapshot && !set.held);
    assert_eq!(set.installed, Some("26.2".into()));
    assert_eq!(set.old.policy, GamePolicy::LatestRelease);
    assert_eq!((set.new.policy, set.new.version), (GamePolicy::Exact, Some("26.1".into())));
    // Only `instance.toml` changed.
    assert_eq!(t.lock().game.version, "26.2".into());

    let (result, _) = t.update_answering(|q| {
        if let Question::BackUp(ask) = q {
            ask.answer(Vec::new());
        }
    });
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(t.lock().game.version, "26.1".into());
    assert_eq!(changed.backups.len(), 1, "worlds are backed up first");

    let set = t.set_game(GameChoice::LatestRelease).unwrap();
    assert!(set.changed() && !set.older);
    assert_eq!(set.new.version, None);
    t.update_answering(|q| {
        if let Question::BackUp(ask) = q {
            ask.answer(Vec::new());
        }
    })
    .0
    .unwrap();
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
fn an_exact_version_has_to_exist() {
    let t = on_26_1();
    let error = t.set_game(GameChoice::Exact("9.9".into())).unwrap_err();
    assert!(matches!(&error, SetGameError::NoVersion(v) if *v == "9.9".into()), "{error:?}");
    assert_eq!(t.instance.spec().unwrap().game.policy, GamePolicy::LatestRelease);
    // Nothing to compare with before it's installed.
    let set = t.set_game(GameChoice::Exact("26.1".into())).unwrap();
    assert!(!set.older && set.installed.is_none());
}

#[test]
fn the_same_choice_changes_nothing() {
    let t = on_26_1();
    assert!(!t.set_game(GameChoice::LatestRelease).unwrap().changed());
    let set = t.set_game(GameChoice::LatestSnapshot).unwrap();
    assert!(set.changed() && set.snapshot);
    assert!(!t.set_game(GameChoice::LatestSnapshot).unwrap().changed());
}

#[test]
fn only_an_instance_with_a_pack_follows_one() {
    let t = on_26_1();
    assert!(matches!(t.set_game(GameChoice::FollowPack), Err(SetGameError::NoPack)));
    assert_eq!(t.instance.spec().unwrap().game.policy, GamePolicy::LatestRelease);
}

#[test]
fn a_held_instance_says_so() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.changed();
    t.launcher.rollback(t.id(), |_| {}).wait().unwrap().unwrap();
    assert!(t.set_game(GameChoice::LatestSnapshot).unwrap().held);
}
