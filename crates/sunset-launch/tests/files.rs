// SPDX-License-Identifier: GPL-2.0-or-later
mod common;

use std::fs;

use common::*;
use serde_json::json;
use sunset_launch::*;
use sunset_mojang::{Arch, Platform};
use sunset_net::{BatchError, Cancel, Client, Config, Error};

fn run(test: &Test) -> (Result<Game, LaunchError>, Vec<(Step, usize)>) {
    let game = test.game();
    prepare(|ctx| game.prepare(ctx))
}

#[test]
fn downloads_what_is_missing_and_only_that() {
    let t = Test::new();
    let (version, steps) = run(&t);
    assert_eq!(version.unwrap().version.id.as_str(), "26.9");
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
fn a_full_check_reads_everything() {
    let t = Test::new();
    run(&t).0.unwrap();
    t.server.asked();
    let game = t.game();
    let (found, seen) = prepare_with(Check::Full(&Checked::default()), |ctx| game.prepare(ctx));
    found.unwrap();
    assert!(seen.steps.is_empty() && seen.damaged.is_empty());
    assert_eq!(seen.checked, [(Step::Version, 1), (Step::Game, 2), (Step::Game, 2)]);

    // The same size as before, so only reading it tells.
    let client = t.folder.client(&"26.9".parse().unwrap());
    let size = fs::metadata(&client).unwrap().len() as usize;
    fs::write(&client, vec![b'x'; size]).unwrap();
    let (found, seen) = prepare(|ctx| game.prepare(ctx));
    assert!(found.is_ok() && seen.is_empty(), "not read");
    let library = t.folder.path().join("libraries/org/lwjgl/lwjgl/3/lwjgl-3-natives-linux.jar");
    fs::remove_file(&library).unwrap();

    // A report changes nothing, and downloads nothing.
    let checked = Checked::default();
    let (found, seen) = prepare_with(Check::Report(&checked), |ctx| game.prepare(ctx));
    found.unwrap();
    assert!(seen.steps.is_empty());
    assert_eq!(seen.damaged, std::slice::from_ref(&client));
    assert_eq!(seen.missing, std::slice::from_ref(&library));
    assert!(t.server.asked().is_empty());
    assert_eq!(fs::read(&client).unwrap(), vec![b'x'; size]);
    // What was read once isn't read again, as for another instance.
    let (found, seen) = prepare_with(Check::Report(&checked), |ctx| game.prepare(ctx));
    found.unwrap();
    assert!(seen.damaged.is_empty() && seen.missing.is_empty());

    let checked = Checked::default();
    let (found, seen) = prepare_with(Check::Full(&checked), |ctx| game.prepare(ctx));
    found.unwrap();
    assert_eq!(seen.steps, [(Step::Game, 2)]);
    assert_eq!(seen.damaged, std::slice::from_ref(&client));
    assert_eq!(seen.missing, std::slice::from_ref(&library));
    assert_eq!(t.server.asked(), ["/client.jar", "/lwjgl.jar"]);
    assert_ne!(fs::read(&client).unwrap(), vec![b'x'; size]);
    fs::write(&client, vec![b'x'; size]).unwrap();
    let (found, seen) = prepare_with(Check::Full(&checked), |ctx| game.prepare(ctx));
    found.unwrap();
    assert!(seen.damaged.is_empty() && seen.steps.is_empty(), "read already");
}

#[test]
fn a_full_check_carries_on_past_what_it_can_not_replace() {
    let t = Test::new();
    run(&t).0.unwrap();
    t.server.asked();
    // Where the client goes is a folder with something in it, which no file
    // can be renamed over, as Windows won't over a file in use.
    let client = t.folder.client(&"26.9".parse().unwrap());
    fs::remove_file(&client).unwrap();
    fs::create_dir_all(client.join("x")).unwrap();
    let library = t.folder.path().join("libraries/org/lwjgl/lwjgl/3/lwjgl-3-natives-linux.jar");
    let size = fs::metadata(&library).unwrap().len() as usize;
    fs::write(&library, vec![b'x'; size]).unwrap();
    let game = t.game();
    let (found, seen) = prepare_with(Check::Full(&Checked::default()), |ctx| game.prepare(ctx));
    found.unwrap();
    assert_eq!(seen.damaged, [client.clone(), library.clone()]);
    assert_eq!(seen.unreplaced, std::slice::from_ref(&client));
    assert!(seen.missing.is_empty(), "a folder is something");
    assert_ne!(fs::read(&library).unwrap(), vec![b'x'; size], "replaced all the same");

    // Without a full check, that stops it.
    let (found, _) = prepare(|ctx| game.prepare(ctx));
    assert!(matches!(found, Err(LaunchError::Download(_))), "{found:?}");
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
    let check = Check::Quick;
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut |_| {}, check };
    let error = t.game().prepare(&mut ctx).unwrap_err();
    let cancelled = LaunchError::Download(BatchError { index: None, error: Error::Cancelled });
    assert_eq!(error.to_string(), cancelled.to_string());
}
