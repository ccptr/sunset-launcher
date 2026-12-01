// SPDX-License-Identifier: GPL-2.0-or-later
//! Running something, with a script in place of Java.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc;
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

/// A version whose game arguments are just the token, run by this script.
fn command(t: &mut Test, script: &str) -> GameCommand {
    t.json["arguments"]["game"] = json!(["${auth_access_token}"]);
    let java = t.dir.0.join("java");
    fs::write(&java, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    let runtime = JavaRuntime {
        files: t.game(),
        java: Java::Own(java),
        options: Default::default(),
        game_dir: t.dir.0.join("game"),
        natives: t.dir.0.join("natives"),
    };
    prepare(|ctx| runtime.prepare(ctx)).0.unwrap().command(&session())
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

#[test]
fn runs_in_the_game_folder() {
    let mut t = Test::new();
    let (lines, success) = run(&mut t, "pwd -P; exit 3");
    let game = t.dir.0.join("game").canonicalize().unwrap();
    assert_eq!((lines, success), (vec![game.to_str().unwrap().to_owned()], false));
}

#[test]
fn both_outputs_are_read_and_have_no_token() {
    let script = "echo out; echo err >&2; for a; do last=$a; done; echo \"(token:$last)\" >&2";
    let (mut lines, success) = run(&mut Test::new(), script);
    lines.sort();
    assert_eq!((lines, success), (vec!["(token:***)".into(), "err".into(), "out".into()], true));
}

#[test]
fn a_lot_of_output_does_not_stop_it() {
    let script = "i=0; while [ $i -lt 20000 ]; do echo 0123456789; echo x >&2; i=$((i+1)); done";
    let (lines, success) = run(&mut Test::new(), script);
    assert_eq!((lines.len(), success), (40_000, true));
}

#[test]
fn what_it_opened_is_not_waited_for() {
    let start = Instant::now();
    let (lines, success) = run(&mut Test::new(), "sleep 30 & echo done");
    assert_eq!((lines, success), (vec!["done".into()], true));
    assert!(start.elapsed() < Duration::from_secs(20));
}

#[test]
fn it_can_be_killed() {
    let mut t = Test::new();
    let command = command(&mut t, "exec sleep 30");
    let mut game = command.spawn(&t.dir.0.join("log"), |_| {}).unwrap();
    assert!(game.try_wait().unwrap().is_none());
    game.kill().unwrap();
    assert!(!game.wait().unwrap().success());
}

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

#[test]
fn what_can_not_be_started() {
    let mut t = Test::new();
    let command = command(&mut t, "");
    let java = t.dir.0.join("java");
    fs::set_permissions(&java, fs::Permissions::from_mode(0o600)).unwrap();
    let error = command.spawn(&t.dir.0.join("log"), |_| {}).unwrap_err();
    assert!(matches!(&error, LaunchError::File { path, .. } if *path == java), "{error}");
}
