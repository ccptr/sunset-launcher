// SPDX-License-Identifier: GPL-2.0-or-later
//! Updates, with versions and files that are made up.

mod common;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, mpsc};

use common::*;
use sunset_core::*;
use sunset_net::Error;

#[test]
fn a_new_instance_gets_its_mods_and_what_they_need() {
    let t = on_26_1();
    let (result, events) = t.update_answering(|_| panic!("nothing to ask"));
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.change.diff.game, Some((None, "26.1".into())));
    assert!(changed.backups.is_empty());
    let lock = t.lock();
    assert_eq!(lock.loader.as_ref().unwrap().version, "0.19.0");
    assert_eq!(active(&lock), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
    for m in &lock.mods {
        assert!(t.launcher.store().contains(&m.file.unwrap()));
    }
    // Zoom's jar, then lib's, which zoom's says it needs.
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), 2);
    let steps: Vec<Step> = events
        .iter()
        .filter_map(|e| if let EventKind::Step(s) = e { Some(*s) } else { None })
        .collect();
    assert_eq!(steps.first(), Some(&Step::Importing));
    assert_eq!(steps.last(), Some(&Step::Committing));
    assert!(events.contains(&EventKind::Progress { done: 1, of: 1 }));
}

#[test]
fn nothing_new_is_up_to_date() {
    let t = on_26_1();
    t.changed();
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), 2);
}

#[test]
fn a_version_no_longer_listed_stays() {
    let t = on_26_1();
    t.changed();
    let mut now = t.fake.now();
    let zoom = now.versions.remove(&key("zoom")).unwrap();
    now.unlisted.extend(zoom);
    drop(now);
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
}

#[test]
fn a_game_bump_backs_up_worlds_first() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    bump(&t);
    // Unanswered, nothing changes.
    assert!(matches!(t.update().unwrap().outcome, Outcome::Unanswered));
    assert_eq!(t.lock().game.version, "26.1".into());
    assert!(t.instance.all_backups().unwrap().is_empty());

    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let (result, _) = t.update_answering(move |q| {
        if let Question::BackUp(ask) = q {
            seen.lock().unwrap().extend(ask.about().iter().map(|w| w.name.clone()));
            ask.answer(Vec::new());
        }
    });
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.change.diff.game, Some((Some("26.1".into()), "26.2".into())));
    assert_eq!(changed.backups.len(), 1);
    assert!(changed.backups[0].path.is_file());
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-2"), ("zoom", "zoom-2")]));
    assert_eq!(*asked.lock().unwrap(), ["World"]);
}

#[test]
fn a_backup_can_be_skipped() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    t.world("Other");
    bump(&t);
    let (result, _) = t.update_answering(|q| {
        if let Question::BackUp(ask) = q {
            ask.answer(vec!["World".into()]);
        }
    });
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    let backed_up: Vec<_> = changed.backups.iter().map(|b| b.world.clone()).collect();
    assert_eq!(backed_up, ["Other"]);
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
#[cfg(unix)]
fn a_world_that_cant_be_backed_up_stops_the_bump_unless_skipped() {
    let t = on_26_1();
    t.changed();
    let world = t.world("Broken");
    std::os::unix::fs::symlink(t.folder.join("nowhere"), world.join("region")).unwrap();
    t.world("Fine");
    bump(&t);
    let answering = |go_on: Option<bool>| {
        move |q: &Question| match q {
            Question::BackUp(ask) => ask.answer(Vec::new()),
            Question::Optional(_) => unreachable!("there is no pack"),
            Question::Update(_) => unreachable!("updates don't launch"),
            Question::Eula(_) => unreachable!("nothing is made"),
            Question::Downloads(_) => unreachable!("everything can be downloaded"),
            Question::Track(_) => unreachable!("there are no local files"),
            Question::NotBackedUp(ask) => {
                if let Some(go_on) = go_on {
                    ask.answer(go_on);
                }
            }
        }
    };
    for go_on in [None, Some(false)] {
        let outcome = t.update_answering(answering(go_on)).0.unwrap().outcome;
        match (go_on, outcome) {
            (None, Outcome::Unanswered) => {}
            (Some(false), Outcome::NotBackedUp(not)) => {
                let names: Vec<_> = not.iter().map(|n| n.world.clone()).collect();
                assert_eq!(names, ["Broken"]);
            }
            (_, outcome) => panic!("{outcome:?}"),
        }
        assert_eq!(t.lock().game.version, "26.1".into());
        assert!(t.instance.all_backups().unwrap().is_empty());
    }

    let (result, _) = t.update_answering(answering(Some(true)));
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    let backed_up: Vec<_> = changed.backups.iter().map(|b| b.world.clone()).collect();
    assert_eq!(backed_up, ["Fine"]);
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
fn offline_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.fake.now().offline = true;
    assert!(matches!(t.update(), Err(UpdateError::Net(_))));
    assert_eq!(t.lock().game.version, "26.1".into());
}

#[test]
fn a_failed_download_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    let mut now = t.fake.now();
    let url = now.url("lib-2");
    now.files.remove(&url);
    drop(now);
    let Err(UpdateError::Download { file, .. }) = t.update() else { panic!() };
    assert_eq!(file, "lib-2.jar");
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
}

#[test]
fn cancelling_while_asked_changes_nothing() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    bump(&t);
    let (asked, questions) = mpsc::channel();
    let asked = Mutex::new(asked);
    let job = t.launcher.update(t.id(), move |event| {
        if let EventKind::Question(question) = event.kind {
            // Kept, so that it isn't answered by being dropped.
            asked.lock().unwrap().send(question).unwrap();
        }
    });
    let question = questions.recv().unwrap();
    job.cancel();
    assert!(matches!(job.wait().unwrap(), Err(UpdateError::Cancelled)));
    drop(question);
    assert_eq!(t.lock().game.version, "26.1".into());
    assert!(t.instance.all_backups().unwrap().is_empty());
}

#[test]
fn a_mod_with_nothing_for_the_new_version_holds_it_back() {
    let t = on_26_1();
    t.changed();
    let mut now = t.fake.now();
    now.games = vec!["26.2", "26.1"];
    now.add("lib", 2, "26.2", &[]);
    drop(now);
    // Nothing says zoom can be dropped.
    let Outcome::UpToDate { passed_over } = t.update().unwrap().outcome else { panic!() };
    assert_eq!(passed_over.len(), 1);
    assert_eq!(passed_over[0].game, Some("26.2".into()));
    assert_eq!(t.lock().game.version, "26.1".into());
}

#[test]
fn several_projects_are_asked_about_at_once() {
    let names: Vec<String> = (0..12).map(|n| format!("m{n}")).collect();
    let t = Test::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    for name in &names {
        now.add(name, 1, "26.1", &[]);
    }
    drop(now);
    assert_eq!(active(&t.changed().change.lock).len(), 12);
    let most = t.fake.most.load(Ordering::SeqCst);
    assert!((2..=8).contains(&most), "{most}");
}

#[test]
fn a_failed_request_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.fake.now().failing = Some(key("lib"));
    let Err(UpdateError::Net(Error::Status { url, .. })) = t.update() else { panic!() };
    assert_eq!(url, "modrinth:lib");
    assert_eq!(t.lock().game.version, "26.1".into());
}
