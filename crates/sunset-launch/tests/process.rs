// SPDX-License-Identifier: GPL-2.0-or-later
//! Running something, with a script in place of Java.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
#[cfg(unix)]
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use sunset_launch::*;

const TOKEN: &str = "eyJhbGciOiJub25lIn0.c2VjcmV0";

fn session() -> Session {
    Session {
        name: "Alex".into(),
        uuid: "0".repeat(32),
        token: Token::new(TOKEN.into()),
        xuid: None,
        client_id: None,
    }
}

fn java(t: &Test) -> PathBuf {
    t.dir.0.join(if cfg!(windows) { "java.bat" } else { "java" })
}

#[cfg(unix)]
fn make_executable(path: &Path, yes: bool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = if yes { 0o755 } else { 0o600 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(windows)]
fn make_executable(_: &Path, _: bool) {}

/// A version whose game arguments are just the token, run by this script.
fn command(t: &mut Test, script: &str) -> GameCommand {
    t.json["arguments"]["game"] = json!(["${auth_access_token}"]);
    let java = java(t);
    let start = if cfg!(windows) { "" } else { "#!/bin/sh\n" };
    fs::write(&java, format!("{start}{script}\n")).unwrap();
    make_executable(&java, true);
    let runtime = JavaRuntime {
        files: t.game(),
        java: Java::Own(java),
        options: Default::default(),
        game_dir: t.dir.0.join("game"),
        natives: t.dir.0.join("natives"),
    };
    prepare(|ctx| runtime.prepare(ctx)).0.unwrap().command(Some(&session()))
}

/// What it printed, as it's in the log, and whether it succeeded.
fn run(t: &mut Test, script: &str) -> (Vec<String>, bool) {
    let command = command(t, script);
    let log = t.dir.0.join("logs/1.log");
    let (tx, rx) = mpsc::channel();
    let mut game = command.spawn(&log, move |line| tx.send(line.text()).unwrap()).unwrap();
    let status = game.wait().unwrap();
    let lines: Vec<String> = rx.try_iter().collect();
    let written = fs::read_to_string(log).unwrap();
    assert_eq!(written, lines.iter().map(|l| format!("{l}\n")).collect::<String>());
    (lines, status.success())
}

#[cfg(unix)]
#[test]
fn runs_in_the_game_folder() {
    let mut t = Test::new();
    let (lines, success) = run(&mut t, "pwd -P; exit 3");
    let game = t.dir.0.join("game").canonicalize().unwrap();
    assert_eq!((lines, success), (vec![game.to_str().unwrap().to_owned()], false));
}

#[cfg(unix)]
#[test]
fn both_outputs_are_read_and_have_no_token() {
    let script = "echo out; echo err >&2; for a; do last=$a; done; echo \"(token:$last)\" >&2";
    let (mut lines, success) = run(&mut Test::new(), script);
    lines.sort();
    assert_eq!((lines, success), (vec!["(token:***)".into(), "err".into(), "out".into()], true));
}

#[cfg(unix)]
#[test]
fn a_lot_of_output_does_not_stop_it() {
    let script = "i=0; while [ $i -lt 20000 ]; do echo 0123456789; echo x >&2; i=$((i+1)); done";
    let (lines, success) = run(&mut Test::new(), script);
    assert_eq!((lines.len(), success), (40_000, true));
}

#[cfg(unix)]
#[test]
fn what_it_opened_is_not_waited_for() {
    let start = Instant::now();
    let (lines, success) = run(&mut Test::new(), "sleep 30 & echo done");
    assert_eq!((lines, success), (vec!["done".into()], true));
    assert!(start.elapsed() < Duration::from_secs(20));
}

#[cfg(unix)]
#[test]
fn it_can_be_killed() {
    let mut t = Test::new();
    let command = command(&mut t, "exec sleep 30");
    let mut game = command.spawn(&t.dir.0.join("log"), |_| {}).unwrap();
    assert!(game.console().is_none(), "only a server has one");
    assert!(game.try_wait().unwrap().is_none());
    game.kill().unwrap();
    assert!(!game.wait().unwrap().success());
}

#[cfg(unix)]
#[test]
fn a_log_is_never_overwritten() {
    let mut t = Test::new();
    let log = t.dir.0.join("log");
    fs::write(&log, "mine").unwrap();
    let command = command(&mut t, "touch started");
    assert!(matches!(command.spawn(&log, |_| {}), Err(LaunchError::File { .. })));
    assert_eq!(fs::read_to_string(log).unwrap(), "mine");
    assert!(!t.dir.0.join("game/started").exists());
}

#[cfg(unix)]
#[test]
fn what_can_not_be_started() {
    let mut t = Test::new();
    let command = command(&mut t, "");
    let java = java(&t);
    make_executable(&java, false);
    let log = t.dir.0.join("log");
    let error = command.spawn(&log, |_| {}).unwrap_err();
    assert!(!log.exists(), "an empty log is no use");
    assert!(matches!(&error, LaunchError::File { path, .. } if *path == java), "{error}");
}

/// What differs on Windows: how it's started, and how lines end.
#[cfg(windows)]
#[test]
fn on_windows() {
    let script = "@echo off\r\necho out\r\necho err 1>&2\r\ncd\r\nexit /b 3\r\n";
    let mut t = Test::new();
    let (mut lines, success) = run(&mut t, script);
    lines.sort();
    let game = t.dir.0.join("game");
    let game = game.to_str().unwrap().to_owned();
    let mut expected = vec!["err".to_owned(), game, "out".to_owned()];
    expected.sort();
    let lines: Vec<String> = lines.iter().map(|l| l.trim_end().to_owned()).collect();
    assert_eq!((lines, success), (expected, false));
}
