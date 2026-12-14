// SPDX-License-Identifier: GPL-2.0-or-later
//! Really starts the game, offline, from Mojang's and Fabric's own servers.
//!
//! ```sh
//! SUNSET_LIVE_DIR=~/.cache/sunset-live SUNSET_LIVE_VERSION=1.21 ALSOFT_DRIVERS=null \
//!     xvfb-run -a cargo test -p sunset-launch --test live -- --ignored --nocapture
//! ```
//!
//! What is downloaded stays there. The version is the latest release if it isn't
//! given. With `SUNSET_LIVE_LOADER=fabric` it has Fabric's newest loader, or
//! the one `SUNSET_LIVE_LOADER_VERSION` names.
//!
//! The server isn't given Minecraft's EULA, so it stops where it asks for it. So
//! does the one put in a folder of its own, started by its script.
#![cfg(debug_assertions)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use sunset_launch::*;
use sunset_loader::Fabric;
use sunset_mojang::{Folder, Mojang, Platform};
use sunset_net::{Cancel, Client, Config};
use sunset_types::{Side, VersionKind};

/// Enough for a slow computer without a graphics card.
const TIME: Duration = Duration::from_secs(480);

/// What to start, from the variables, and where it all goes.
fn runtime(side: Side, instance: &str) -> (JavaRuntime, PathBuf, Client) {
    let variable = |name: &str| std::env::var(name).ok();
    let root = PathBuf::from(variable("SUNSET_LIVE_DIR").expect("SUNSET_LIVE_DIR isn't set"));
    let net = Client::new(Config::default());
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
        let version = match variable("SUNSET_LIVE_LOADER_VERSION") {
            Some(version) => version,
            None => {
                let versions = fabric.versions().unwrap();
                let newest = versions.for_game(&entry.game_id()).first().expect("no loader");
                newest.version.clone()
            }
        };
        fabric.profile(&entry.game_id(), &version, side).unwrap().expect("no profile")
    });
    let instance = root.join(instance);
    let runtime = JavaRuntime {
        files: GameFiles {
            folder: Folder::new(root.join("mojang")),
            platform: Platform::current().unwrap(),
            side,
            entry,
            profile,
        },
        java: Java::Mojang { folder: root.join("runtimes/java"), index: mojang.java().unwrap() },
        options: Default::default(),
        game_dir: instance.join("game"),
        natives: instance.join("natives"),
    };
    (runtime, instance, net)
}

/// Downloads what isn't there, and checks it again.
fn prepare(runtime: &JavaRuntime, net: &Client) -> Prepared {
    let cancel = Cancel::new();
    let mut on_event = |event| match event {
        LaunchEvent::Downloading { step, files, bytes } => {
            println!("{step:?}: {files} files, {} MiB", bytes >> 20);
        }
        LaunchEvent::Download(sunset_net::Event::Retrying { error, .. }) => println!("{error}"),
        LaunchEvent::Download(_) | LaunchEvent::Checking { .. } => {}
        event => panic!("{event:?}"),
    };
    let check = Check::Quick;
    let mut ctx = LaunchCtx { net, cancel: &cancel, on_event: &mut on_event, check };
    let prepared = runtime.prepare(&mut ctx).unwrap();

    // Once everything is there, checking it doesn't take long.
    let start = Instant::now();
    let mut none = |event| panic!("{event:?}, though everything is there");
    let mut ctx = LaunchCtx { net, cancel: &cancel, on_event: &mut none, check };
    assert_eq!(runtime.prepare(&mut ctx).unwrap(), prepared);
    println!("Checked {} in {:?}", runtime.files.entry.id, start.elapsed());

    // Reading all of it finds nothing wrong either.
    let start = Instant::now();
    let mut only_reading = |event| match event {
        LaunchEvent::Checking { .. } => {}
        event => panic!("{event:?}, though everything is as it should be"),
    };
    let checked = Checked::default();
    let check = Check::Full(&checked);
    let mut ctx = LaunchCtx { net, cancel: &cancel, on_event: &mut only_reading, check };
    assert_eq!(runtime.prepare(&mut ctx).unwrap(), prepared);
    println!("Read all of {} in {:?}", runtime.files.entry.id, start.elapsed());
    prepared
}

fn log(instance: &Path) -> PathBuf {
    let time = UNIX_EPOCH.elapsed().unwrap().as_secs();
    instance.join(format!("logs/{time}.log"))
}

#[test]
#[ignore = "downloads the game and starts it"]
fn starts_the_game() {
    let (runtime, instance, net) = runtime(Side::Client, "instance");
    let fabric = runtime.files.profile.is_some();
    let prepared = prepare(&runtime, &net);
    let log = log(&instance);
    let (tx, rx) = mpsc::channel();
    let command = prepared.command(Some(&Session::placeholder()));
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

#[test]
#[ignore = "downloads a server and starts it"]
fn starts_a_server() {
    let (runtime, instance, net) = runtime(Side::Server, "server");
    let fabric = runtime.files.profile.is_some();
    let prepared = prepare(&runtime, &net);
    // Only the server writes it, and it says the EULA wasn't accepted.
    let _ = fs::remove_file(runtime.game_dir.join("eula.txt"));
    let (tx, rx) = mpsc::channel();
    let on_line = move |line: &Line| {
        println!("{}", line.text());
        let _ = tx.send(line.text());
    };
    let mut server = prepared.command(None).spawn(&log(&instance), on_line).unwrap();
    assert!(server.console().is_some());
    let end = Instant::now() + TIME;
    let (mut loader, mut eula) = (false, false);
    while !eula {
        match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                loader |= fabric_said(&line);
                eula = line.contains("You need to agree to the EULA");
            }
            Err(_) => break,
        }
    }
    let status = match eula {
        true => server.wait().unwrap(),
        false => {
            let _ = server.kill();
            server.wait().unwrap()
        }
    };
    assert!(eula, "it didn't get to the EULA");
    assert_eq!(loader, fabric);
    assert!(fs::read_to_string(runtime.game_dir.join("eula.txt")).unwrap().contains("eula=false"));
    println!("It stopped there: {status}");
}

#[test]
#[ignore = "downloads a server, puts it in a folder of its own and starts it there"]
fn starts_a_server_folder() {
    let (runtime, folder, net) = runtime(Side::Server, "server-folder");
    let fabric = runtime.files.profile.is_some();
    let cancel = Cancel::new();
    let mut quiet = |_| {};
    let check = Check::Quick;
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut quiet, check };
    let server = runtime.files.server_folder(&Default::default(), &mut ctx).unwrap();
    let version = runtime.files.prepare(&mut ctx).unwrap().version;
    let platform = &runtime.files.platform;
    let java = runtime.java.prepare(&mut ctx, platform, &version.java_version).unwrap();

    let _ = fs::remove_dir_all(&folder);
    server.place(&folder, &format!("Minecraft {}", version.id), true, check).unwrap();
    let mut command = if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.arg("/c").arg(folder.join("start.bat"));
        command
    } else {
        let mut command = Command::new("sh");
        command.arg(folder.join("start.sh"));
        command
    };
    // From elsewhere, as the script finds its folder itself.
    let out = command.env("JAVA", java).stdin(Stdio::null()).output().unwrap();
    let out = String::from_utf8_lossy(&out.stdout);
    println!("{out}");
    assert!(out.contains("You need to agree to the EULA"), "it didn't get to the EULA");
    assert_eq!(fabric_said(&out), fabric);
    assert!(fs::read_to_string(folder.join("eula.txt")).unwrap().contains("eula=false"));
}

/// Whether Fabric's loader said it loaded, as a newer or an older one says it.
fn fabric_said(text: &str) -> bool {
    text.contains("with Fabric Loader") || text.contains("- fabricloader ")
}
