// SPDX-License-Identifier: GPL-2.0-or-later
//! Launches, with a script in place of Java, versions of the game from a local
//! server, and mods that are made up.
#![cfg(debug_assertions)]

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};

use common::*;
use sunset_core::*;
use sunset_launch::Line;
use sunset_types::*;

/// Makes the instance's Java this script.
fn java(t: &Test, script: &str) {
    let path = t.folder.join(if cfg!(windows) { "java.bat" } else { "java" });
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.java.path = Some(path.to_str().unwrap().to_owned())).unwrap();
}

/// Prints its arguments, and fails with 3.
fn echo(t: &Test) {
    match cfg!(windows) {
        true => java(t, "@echo off\r\necho %*\r\nexit /b 3\r\n"),
        false => java(t, "#!/bin/sh\necho \"$@\"\nexit 3\n"),
    }
}

/// `zoom` on 26.1, which the game can be played on, and Java that echoes.
fn playable() -> (Test, Server) {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    echo(&t);
    (t, server)
}

/// Launches with a placeholder, answering each question with `answer`.
fn launch_answering(
    t: &Test,
    update: Option<WhenToUpdate>,
    answer: impl Fn(&Question) + Send + Sync + 'static,
) -> (Result<Played, LaunchError>, Vec<EventKind>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let options = LaunchOptions { update, player: Player::Placeholder };
    let job = t.launcher.launch(t.id(), options, move |event| {
        if let EventKind::Question(question) = event.kind {
            return answer(&question);
        }
        let _ = tx.lock().unwrap().send(event.kind);
    });
    let result = job.wait().unwrap();
    (result, rx.try_iter().collect())
}

fn launch(t: &Test, update: Option<WhenToUpdate>) -> (Result<Played, LaunchError>, Vec<EventKind>) {
    launch_answering(t, update, |q| panic!("nothing to ask: {q:?}"))
}

/// What the game printed.
fn lines(events: &[EventKind]) -> Vec<String> {
    let text = |e: &EventKind| match e {
        EventKind::Line(Line::Plain(text)) => Some(text.trim_end().to_owned()),
        _ => None,
    };
    events.iter().filter_map(text).collect()
}

/// The version that was played, from what the script printed.
fn version_played(events: &[EventKind]) -> String {
    let lines = lines(events);
    let line = lines.iter().find(|l| l.contains("--version")).expect("no arguments printed");
    line.split("--version ").nth(1).unwrap().split(' ').next().unwrap().to_owned()
}

fn exited(played: &Played) -> Option<i32> {
    played.status.code()
}

#[test]
fn a_new_instance_is_installed_then_played() {
    let (t, _server) = playable();
    let (result, events) = launch(&t, None);
    let played = result.unwrap();
    let Some(Ok(Updated { outcome: Outcome::Changed(_), .. })) = &played.update else {
        panic!("{:?}", played.update);
    };
    assert_eq!(exited(&played), Some(3));
    assert_eq!(played.online, Some(false));
    assert_eq!(version_played(&events), "26.1");
    assert!(t.instance.game().join("mods/zoom-1.jar").is_file());
    let log = fs::read_to_string(&played.log).unwrap();
    assert!(log.contains("--version 26.1"), "{log}");
    assert!(played.log.starts_with(t.instance.folder().join("logs")));
    let running = events.iter().position(|e| matches!(e, EventKind::Running { .. })).unwrap();
    let ended = events.iter().position(|e| matches!(e, EventKind::Exited(_))).unwrap();
    assert!(running < ended);
    assert!(events.contains(&EventKind::Step(Step::Assembling)));
}

/// Installed on 26.1, and 26.2 is out.
fn bumped() -> (Test, Server) {
    let (t, server) = playable();
    t.changed();
    bump(&t);
    (t, server)
}

#[test]
fn before_updates_then_plays() {
    let (t, _server) = bumped();
    let (result, events) = launch(&t, Some(WhenToUpdate::Before));
    let played = result.unwrap();
    assert!(matches!(played.update, Some(Ok(Updated { outcome: Outcome::Changed(_), .. }))));
    assert_eq!(version_played(&events), "26.2");
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
fn after_plays_then_updates() {
    let (t, _server) = bumped();
    let (result, events) = launch(&t, Some(WhenToUpdate::After));
    let played = result.unwrap();
    assert!(matches!(played.update, Some(Ok(Updated { outcome: Outcome::Changed(_), .. }))));
    assert_eq!(version_played(&events), "26.1");
    assert_eq!(t.lock().game.version, "26.2".into());
    // Committed once the game had ended.
    let ended = events.iter().position(|e| matches!(e, EventKind::Exited(_))).unwrap();
    let committed = events.iter().position(|e| *e == EventKind::Step(Step::Committing)).unwrap();
    assert!(ended < committed);
}

#[test]
fn skipping_plays_as_it_is() {
    let (t, _server) = bumped();
    let (result, events) = launch(&t, Some(WhenToUpdate::Skip));
    assert!(result.unwrap().update.is_none());
    assert_eq!(version_played(&events), "26.1");
    assert_eq!(t.lock().game.version, "26.1".into());
}

#[test]
fn ask_asks_and_unanswered_doesnt_play() {
    let (t, _server) = bumped();
    let (result, events) = launch_answering(&t, None, |_| {});
    assert!(matches!(result, Err(LaunchError::Unanswered)), "{result:?}");
    assert!(lines(&events).is_empty());
    assert!(!t.instance.folder().join("logs").exists());
    assert_eq!(t.lock().game.version, "26.1".into());

    let (result, events) = launch_answering(&t, None, |q| match q {
        Question::Update(ask) => {
            assert_eq!(ask.about().diff.game, Some((Some("26.1".into()), "26.2".into())));
            ask.answer(WhenToUpdate::Before);
        }
        _ => panic!("{q:?}"),
    });
    result.unwrap();
    assert_eq!(version_played(&events), "26.2");
}

#[test]
fn the_setting_decides_without_asking() {
    let (t, _server) = bumped();
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.updates.at_launch = Some(AtLaunch::Before)).unwrap();
    drop(claim);
    let (result, events) = launch(&t, None);
    result.unwrap();
    assert_eq!(version_played(&events), "26.2");
}

#[test]
fn offline_plays_as_it_is() {
    let (t, _server) = bumped();
    t.fake.now().offline = true;
    let (result, events) = launch(&t, Some(WhenToUpdate::Before));
    let played = result.unwrap();
    assert!(matches!(played.update, Some(Err(UpdateError::Net(_)))), "{:?}", played.update);
    assert_eq!(version_played(&events), "26.1");
}

#[test]
fn offline_a_new_instance_cant_be_played() {
    let (t, _server) = playable();
    t.fake.now().offline = true;
    let (result, _) = launch(&t, Some(WhenToUpdate::Skip));
    assert!(matches!(result, Err(LaunchError::NotInstalled(Some(_)))), "{result:?}");
}

#[test]
fn an_account_is_needed() {
    let (t, _server) = playable();
    t.changed();
    let launch = |player: Player| {
        let options = LaunchOptions { update: Some(WhenToUpdate::Skip), player };
        t.launcher.launch(t.id(), options, |_| {}).wait().unwrap()
    };
    let result = launch(Player::Chosen);
    assert!(matches!(result, Err(LaunchError::NoAccount)), "{result:?}");
    let result = launch(Player::Account("nobody".into()));
    assert!(matches!(result, Err(LaunchError::Auth(_))), "{result:?}");
}

#[test]
fn a_version_mojang_doesnt_list_cant_be_played() {
    let (t, _server) = playable();
    t.changed();
    t.fake.now().entries.clear();
    let (result, _) = launch(&t, Some(WhenToUpdate::Skip));
    assert!(matches!(result, Err(LaunchError::NoVersion(_))), "{result:?}");
}

#[test]
#[cfg(unix)]
fn cancelling_ends_the_game() {
    let (t, _server) = playable();
    t.changed();
    java(&t, "#!/bin/sh\necho started\nexec sleep 60\n");
    let (started, rx) = mpsc::channel();
    let started = Mutex::new(started);
    let options = LaunchOptions { update: Some(WhenToUpdate::Skip), player: Player::Placeholder };
    let job = t.launcher.launch(t.id(), options, move |event| {
        if let EventKind::Line(_) = event.kind {
            let _ = started.lock().unwrap().send(());
        }
    });
    rx.recv().unwrap();
    job.cancel();
    let played = job.wait().unwrap().unwrap();
    assert!(!played.status.success());
    assert_eq!(exited(&played), None, "killed, so no exit code");
}

#[test]
fn logs_get_names_of_their_own() {
    let (t, _server) = playable();
    t.changed();
    let first = launch(&t, Some(WhenToUpdate::Skip)).0.unwrap().log;
    let second = launch(&t, Some(WhenToUpdate::Skip)).0.unwrap().log;
    assert_ne!(first, second);
    let logs: Vec<PathBuf> = fs::read_dir(t.instance.folder().join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(logs.len(), 2);
}

/// `t`'s instance, made a server.
fn make_server(t: &Test) {
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.game.side = Side::Server).unwrap();
}

#[test]
fn a_server_plays_as_nobody() {
    let (t, _server) = playable();
    make_server(&t);
    let launch = |player: Player| {
        let options = LaunchOptions { update: None, player };
        t.launcher.launch(t.id(), options, |_| {}).wait().unwrap()
    };
    let result = launch(Player::Account("someone".into()));
    assert!(matches!(result, Err(LaunchError::ServerAccount)), "{result:?}");

    // There is no account, and it plays anyway.
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let options = LaunchOptions { update: None, player: Player::Chosen };
    let job = t.launcher.launch(t.id(), options, move |event| {
        let _ = tx.lock().unwrap().send(event.kind);
    });
    let played = job.wait().unwrap().unwrap();
    let events: Vec<EventKind> = rx.try_iter().collect();
    assert_eq!((exited(&played), played.online), (Some(3), None));
    let lines = lines(&events);
    let line = lines.iter().find(|l| l.contains("-cp")).expect("no arguments printed");
    assert!(line.ends_with(" fabric.Main nogui"), "{line}");
    let console = events.iter().find_map(|e| match e {
        EventKind::Running { console, .. } => Some(console.is_some()),
        _ => None,
    });
    assert_eq!(console, Some(true));
    assert!(!t.instance.folder().join("natives").exists());
}

#[test]
fn a_standalone_server_runs_its_own_jars() {
    let (t, _server) = playable();
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim
        .edit(|spec| {
            spec.game.side = Side::Server;
            spec.game.standalone = true;
        })
        .unwrap();
    drop(claim);
    let (result, events) = launch(&t, None);
    assert_eq!(exited(&result.unwrap()), Some(3));
    let lines = lines(&events);
    let line = lines.iter().find(|l| l.contains("-jar")).expect("no arguments printed");
    assert!(line.ends_with(" -jar fabric-server-launch.jar nogui"), "{line}");
    let game = t.instance.game();
    for path in ["server.jar", "fabric-server-launch.jar", "start.sh", "start.bat"] {
        assert!(game.join(path).is_file(), "{path}");
    }
    let record = fs::read_to_string(t.instance.folder().join("instance.standalone")).unwrap();
    assert!(record.contains("game = \"26.1\""), "{record}");

    // What Mojang's jar unpacked is left alone, until the version changes.
    fs::create_dir_all(game.join("versions/26.1")).unwrap();
    launch(&t, Some(WhenToUpdate::Skip)).0.unwrap();
    assert!(game.join("versions/26.1").is_dir());
    bump(&t);
    let (result, _) = launch(&t, Some(WhenToUpdate::Before));
    let Some(Ok(Updated { outcome: Outcome::Changed(changed), .. })) = &result.unwrap().update
    else {
        panic!("not updated");
    };
    assert!(changed.unplaced.is_none());
    assert!(!game.join("versions").exists());
    let record = fs::read_to_string(t.instance.folder().join("instance.standalone")).unwrap();
    assert!(record.contains("game = \"26.2\""), "{record}");
}

#[test]
#[cfg(unix)]
fn cancelling_stops_a_server() {
    let (t, _server) = playable();
    make_server(&t);
    t.changed();
    java(&t, "#!/bin/sh\necho started\nread command\necho \"ran $command\"\n");
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let options = LaunchOptions { update: Some(WhenToUpdate::Skip), player: Player::Chosen };
    let job = t.launcher.launch(t.id(), options, move |event| {
        let _ = tx.lock().unwrap().send(event.kind);
    });
    while !matches!(rx.recv().unwrap(), EventKind::Line(_)) {}
    job.cancel();
    let played = job.wait().unwrap().unwrap();
    assert_eq!(exited(&played), Some(0), "it stopped by itself");
    assert_eq!(lines(&rx.try_iter().collect::<Vec<_>>()), ["ran stop"]);
}

#[test]
#[cfg(unix)]
fn a_portable_server_runs_in_its_folder() {
    let (t, server) = (portable_on_26_1(), Server::new());
    serve_games(&t, &server);
    java(&t, "#!/bin/sh\npwd -P\nls mods\nexit 0\n");
    let (played, events) = launch(&t, None);
    assert_eq!(exited(&played.unwrap()), Some(0));
    let folder = fs::canonicalize(t.folder.join("server")).unwrap();
    assert_eq!(lines(&events), [folder.to_str().unwrap(), "lib-1.jar", "zoom-1.jar"]);
    let logs: Vec<_> = fs::read_dir(folder.join("sunset/logs")).unwrap().collect();
    assert_eq!(logs.len(), 1);
    assert!(!folder.join("logs").exists(), "the server's own, if it writes any");
    assert!(!t.folder.join("data/instances/server").exists());
}

#[test]
fn a_mod_turned_off_isnt_placed_and_turned_on_is_again() {
    let (t, _server) = playable();
    let zoom = t.instance.game().join("mods/zoom-1.jar");
    launch(&t, None).0.unwrap();
    assert!(zoom.is_file());
    let toggle = |on| {
        let job = t.launcher.set_enabled(t.id(), vec!["zoom".into()], on, |_| {});
        job.wait().unwrap().unwrap();
    };
    toggle(false);
    launch(&t, Some(WhenToUpdate::Before)).0.unwrap();
    assert!(!zoom.exists());
    toggle(true);
    launch(&t, Some(WhenToUpdate::Before)).0.unwrap();
    assert!(zoom.is_file());
}
