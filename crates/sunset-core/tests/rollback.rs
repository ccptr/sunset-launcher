// SPDX-License-Identifier: GPL-2.0-or-later
//! Rolling back an update, and resuming updates after.

mod common;

use common::*;
use sunset_core::*;
use sunset_resolve::ChangeKind;

impl Test {
    fn rollback_answering(
        &self,
        answer: impl Fn(&Question) + Send + Sync + 'static,
    ) -> Result<RolledBack, UpdateError> {
        let job = self.launcher.rollback(self.id(), move |event| {
            if let EventKind::Question(question) = event.kind {
                answer(&question);
            }
        });
        job.wait().unwrap()
    }

    fn rollback(&self) -> Result<Changed, UpdateError> {
        self.rollback_answering(|_| {}).map(|rolled_back| match rolled_back {
            RolledBack::Done(changed) => *changed,
            other => panic!("{other:?}"),
        })
    }

    fn resume(&self) -> bool {
        self.launcher.resume(self.id(), |_| {}).wait().unwrap().unwrap()
    }
}

/// Installed on 26.1, then updated to 26.2.
fn updated() -> Test {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.changed();
    t
}

fn updated_to(kind: &ChangeKind) -> Option<(&str, &str)> {
    match kind {
        ChangeKind::Updated { from: Some(from), to: Some(to) } => Some((from, to)),
        _ => None,
    }
}

#[test]
fn an_update_says_what_each_mod_went_from_and_to() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    let changed = t.changed();
    let mut mods: Vec<_> =
        changed.change.diff.mods.iter().map(|m| (m.name.as_str(), updated_to(&m.kind))).collect();
    mods.sort();
    assert_eq!(mods, [("lib", Some(("1.0", "2.0"))), ("zoom", Some(("1.0", "2.0")))]);
}

#[test]
fn rolling_back_goes_back_and_holds() {
    let t = updated();
    let rolled_back = t.rollback().unwrap();
    assert_eq!(rolled_back.change.diff.game, Some((Some("26.2".into()), "26.1".into())));
    let zoom = rolled_back.change.diff.mods.iter().find(|m| m.name == "zoom").unwrap();
    assert_eq!(updated_to(&zoom.kind), Some(("2.0", "1.0")));
    let lock = t.lock();
    assert!(lock.game.held);
    assert_eq!(active(&lock), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
    // Held, there are no updates.
    assert!(matches!(t.update().unwrap().outcome, Outcome::Held));

    // Again goes forward, still held.
    let forward = t.rollback().unwrap();
    assert_eq!(forward.change.diff.game, Some((Some("26.1".into()), "26.2".into())));
    assert!(t.lock().game.held);
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-2"), ("zoom", "zoom-2")]));
}

#[test]
fn resuming_lets_updates_go_on() {
    let t = updated();
    t.rollback().unwrap();
    assert!(t.resume());
    assert!(!t.lock().game.held);
    let changed = t.changed();
    assert_eq!(changed.change.diff.game, Some((Some("26.1".into()), "26.2".into())));
    // Not held, resuming does nothing.
    assert!(!t.resume());
}

#[test]
fn there_is_nothing_to_roll_back_to_at_first() {
    let t = on_26_1();
    let nothing = |t: &Test| {
        let rolled_back = t.rollback_answering(|_| panic!("nothing to ask"));
        matches!(
            rolled_back,
            Err(UpdateError::Instance(sunset_instance::Error::NothingToRollBackTo(_)))
        )
    };
    assert!(nothing(&t));
    t.changed();
    assert!(nothing(&t));
}

#[test]
fn worlds_are_backed_up_when_the_game_version_changes() {
    let t = updated();
    t.world("World");
    // Unanswered, nothing changes.
    let rolled_back = t.rollback_answering(|_| {});
    assert!(matches!(rolled_back, Ok(RolledBack::Unanswered)));
    assert_eq!(t.lock().game.version, "26.2".into());
    assert!(!t.lock().game.held);

    let rolled_back = t.rollback_answering(|q| {
        if let Question::BackUp(ask) = q {
            ask.answer(Vec::new());
        }
    });
    let Ok(RolledBack::Done(changed)) = rolled_back else { panic!("{rolled_back:?}") };
    assert_eq!(changed.backups.len(), 1);
    assert_eq!(t.lock().game.version, "26.1".into());
}
