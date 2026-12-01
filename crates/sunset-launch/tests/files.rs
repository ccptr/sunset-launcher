// SPDX-License-Identifier: GPL-2.0-or-later
mod common;

use std::fs;

use common::*;
use serde_json::json;
use sunset_launch::*;
use sunset_mojang::{Arch, Platform, VersionInfo};
use sunset_net::{BatchError, Cancel, Client, Config, Error};

fn run(test: &Test) -> (Result<VersionInfo, LaunchError>, Vec<(Step, usize)>) {
    let game = test.game();
    prepare(|ctx| game.prepare(ctx))
}

#[test]
fn downloads_what_is_missing_and_only_that() {
    let t = Test::new();
    let (version, steps) = run(&t);
    assert_eq!(version.unwrap().id.as_str(), "26.9");
    assert_eq!(steps, [(Step::Version, 1), (Step::Game, 2), (Step::Game, 2)]);
    let all = ["/26.9.json", "/client.jar", "/index.json", "/log.xml", "/lwjgl.jar"];
    assert_eq!(t.server.asked(), all);

    let (version, steps) = run(&t);
    assert_eq!((version.is_ok(), steps), (true, vec![]));
    assert!(t.server.asked().is_empty(), "works without a network");

    fs::remove_file(t.folder.client(&"26.9".parse().unwrap())).unwrap();
    let library = "libraries/org/lwjgl/lwjgl/3/lwjgl-3-natives-linux.jar";
    fs::write(t.folder.path().join(library), "cut").unwrap();
    run(&t).0.unwrap();
    assert_eq!(t.server.asked(), ["/client.jar", "/lwjgl.jar"]);
}

#[test]
fn what_changes_without_a_new_name_is_replaced() {
    let mut t = Test::new();
    run(&t).0.unwrap();
    t.server.asked();
    // The same sizes as before.
    t.json["logging"]["client"] = t.log(b"<configuration/>");
    t.json["assetIndex"] = t.index(b"{\"objects\":  {}}");
    run(&t).0.unwrap();
    assert_eq!(t.server.asked(), ["/26.9.json", "/index.json", "/log.xml"]);
    let log = t.folder.log_config(&"client.xml".parse().unwrap());
    assert_eq!(fs::read(log).unwrap(), b"<configuration/>");
}

#[test]
fn assets_that_are_there_are_left_alone() {
    let mut t = Test::new();
    let sound = sha1(b"sound");
    let path = t.folder.asset(&sound);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "sound").unwrap();
    let object = json!({ "hash": sound, "size": 5 });
    let index = json!({ "objects": { "a": object, "b": object } });
    t.json["assetIndex"] = t.index(index.to_string().as_bytes());
    let (version, steps) = run(&t);
    version.unwrap();
    assert!(steps.iter().all(|(step, _)| *step != Step::Assets));
}

#[test]
fn a_list_of_assets_that_can_not_be_read() {
    let mut t = Test::new();
    t.json["assetIndex"] = t.index(b"[]");
    let error = run(&t).0.unwrap_err();
    assert!(matches!(&error, LaunchError::Assets { id, .. } if id == "30"), "{error}");
}

#[test]
fn a_file_that_can_not_be_had() {
    let mut t = Test::new();
    t.json["downloads"]["client"]["url"] = json!(format!("{}/gone.jar", t.server.base));
    let error = run(&t).0.unwrap_err();
    assert!(matches!(&error, LaunchError::Download(e) if e.error.is_not_found()), "{error}");
    let jar = t.folder.client(&"26.9".parse().unwrap());
    assert!(!jar.exists());
}

#[test]
fn nothing_is_downloaded_for_a_platform_without_natives() {
    let t = Test::new();
    let game = GameFiles { platform: Platform { arch: Arch::Arm64, ..LINUX }, ..t.game() };
    let error = prepare(|ctx| game.prepare(ctx)).0.unwrap_err();
    assert!(matches!(error, LaunchError::NoNatives { .. }), "{error}");
    assert_eq!(t.server.asked(), ["/26.9.json"]);
}

#[test]
fn cancelling_stops_it_even_when_nothing_is_missing() {
    let t = Test::new();
    run(&t).0.unwrap();
    let (net, cancel) = (Client::new(Config::default()), Cancel::new());
    cancel.cancel();
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut |_| {} };
    let error = t.game().prepare(&mut ctx).unwrap_err();
    let cancelled = LaunchError::Download(BatchError { index: None, error: Error::Cancelled });
    assert_eq!(error.to_string(), cancelled.to_string());
}
