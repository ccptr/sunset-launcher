// SPDX-License-Identifier: GPL-2.0-or-later
//! Really starts the game, offline, from Mojang's and Fabric's own servers.
//!
//! ```sh
//! SUNSET_LIVE_DIR=~/.cache/sunset-live SUNSET_LIVE_VERSION=1.21 ALSOFT_DRIVERS=null \
//!     xvfb-run -a cargo test -p sunset-launch --test live -- --ignored --nocapture
//! ```
//!
//! What is downloaded stays there. The version is the latest release if it isn't
//! given. With `SUNSET_LIVE_LOADER=fabric` it has Fabric's newest loader.
#![cfg(debug_assertions)]

use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use sunset_launch::*;
use sunset_loader::Fabric;
use sunset_mojang::{Folder, Mojang, Platform};
use sunset_net::{Cancel, Client, Config};
use sunset_types::{Side, VersionKind};

/// Enough for a slow computer without a graphics card.
const TIME: Duration = Duration::from_secs(480);

#[test]
#[ignore = "downloads the game and starts it"]
fn starts_the_game() {
    let variable = |name: &str| std::env::var(name).ok();
    let root = PathBuf::from(variable("SUNSET_LIVE_DIR").expect("SUNSET_LIVE_DIR isn't set"));
    let (net, cancel) = (Client::new(Config::default()), Cancel::new());
    let mojang = Mojang::new(net.clone());
    let manifest = mojang.manifest().unwrap();
    let entry = match variable("SUNSET_LIVE_VERSION") {
        Some(id) => manifest.versions.iter().find(|v| v.id.as_str() == id),
        None => manifest.versions.iter().find(|v| v.kind == VersionKind::Release),
    };
    let entry = entry.expect("no such version").clone();
    let profile = variable("SUNSET_LIVE_LOADER").map(|loader| {
        assert_eq!(loader, "fabric");
        let fabric = Fabric::new(net.clone());
        let versions = fabric.versions().unwrap();
        let newest = versions.for_game(&entry.game_id()).first().expect("no loader").clone();
        fabric
            .profile(&entry.game_id(), &newest.version, Side::Client)
            .unwrap()
            .expect("no profile")
    });
    let fabric = profile.is_some();
    let game_dir = root.join("instance/game");
    let runtime = JavaRuntime {
        files: GameFiles {
            folder: Folder::new(root.join("mojang")),
            platform: Platform::current().unwrap(),
            side: Side::Client,
            entry: entry.clone(),
            profile,
        },
        java: Java::Mojang { folder: root.join("runtimes/java"), index: mojang.java().unwrap() },
        options: Default::default(),
        game_dir,
        natives: root.join("instance/natives"),
    };
    let mut on_event = |event| match event {
        LaunchEvent::Downloading { step, files, bytes } => {
            println!("{step:?}: {files} files, {} MiB", bytes >> 20);
        }
        LaunchEvent::Download(sunset_net::Event::Retrying { error, .. }) => println!("{error}"),
        LaunchEvent::Download(_) => {}
    };
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut on_event };
    let prepared = runtime.prepare(&mut ctx).unwrap();

    // Once everything is there, checking it doesn't take long.
    let start = Instant::now();
    let mut none = |event| panic!("{event:?}, though everything is there");
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut none };
    assert_eq!(runtime.prepare(&mut ctx).unwrap(), prepared);
    println!("Checked {} in {:?}", entry.id, start.elapsed());

    let time = UNIX_EPOCH.elapsed().unwrap().as_secs();
    let log = root.join(format!("instance/logs/{time}.log"));
    let (tx, rx) = mpsc::channel();
    let command = prepared.command(&Session::placeholder());
    let on_line = move |line: &Line| {
        println!("{}", line.text());
        let _ = tx.send(line.clone());
    };
    let mut game = command.spawn(&log, on_line).unwrap();
    let end = Instant::now() + TIME;
    let (mut user, mut loader, mut drawn) = (false, false, false);
    while !drawn {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Line::Event(event)) => {
                user |= event.message.contains("Setting user: Player");
                loader |= event.message.contains("with Fabric Loader");
                // The textures have been put together.
                drawn = event.message.contains("Created: ") && event.message.contains("atlas");
            }
            Ok(Line::Plain(_)) => {}
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let ended = game.try_wait().unwrap();
    let _ = game.kill();
    game.wait().unwrap();
    assert_eq!(ended, None, "it ended by itself");
    assert!(user && drawn, "user: {user}, drawn: {drawn}");
    assert_eq!(loader, fabric);
}
