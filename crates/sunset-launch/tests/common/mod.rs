// SPDX-License-Identifier: GPL-2.0-or-later
//! A small version of the game, from a local server.
#![allow(dead_code, reason = "each test uses some of it")]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf, absolute};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use sunset_launch::*;
use sunset_mojang::{Arch, Entry, Folder, Os, Platform};
use sunset_net::{Cancel, Client, Config, Event};
use sunset_types::{Sha1Hash, Side, VersionKind};

pub const LINUX: Platform = Platform { os: Os::Linux, arch: Arch::X86_64, version: None };

/// A folder of its own, removed afterwards.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-launch-{}-{count}", std::process::id());
        // Under Wine it's a path without a drive.
        let path = absolute(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)).unwrap();
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn sha1(bytes: &[u8]) -> Sha1Hash {
    Sha1Hash::from_bytes(Sha1::digest(bytes).into())
}

/// Answers by path, and with 404 to everything else.
#[derive(Default)]
struct State {
    answers: BTreeMap<String, Vec<u8>>,
    paths: Vec<String>,
}

pub struct Server {
    pub base: String,
    state: Arc<Mutex<State>>,
}

impl Server {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state: Arc<Mutex<State>> = Arc::default();
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while reader.read_line(&mut head).unwrap_or(0) > 2 {}
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let mut state = shared.lock().unwrap();
                let (code, body) = match state.answers.get(&path) {
                    Some(body) => (200, body.clone()),
                    None => (404, Vec::new()),
                };
                state.paths.push(path);
                let length = body.len();
                let head =
                    format!("HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}");
                let _ = write!(stream, "{head}\r\n\r\n").and_then(|()| stream.write_all(&body));
            }
        });
        Self { base, state }
    }

    /// What version JSONs say about a file.
    pub fn file(&self, path: &str, contents: &[u8]) -> Value {
        self.state.lock().unwrap().answers.insert(path.to_owned(), contents.to_vec());
        let url = format!("{}{path}", self.base);
        json!({ "url": url, "sha1": sha1(contents), "size": contents.len() })
    }

    /// Which paths were asked for since the last time, sorted.
    pub fn asked(&self) -> Vec<String> {
        let mut paths = std::mem::take(&mut self.state.lock().unwrap().paths);
        paths.sort();
        paths
    }
}

pub struct Test {
    pub dir: Dir,
    pub server: Server,
    pub folder: Folder,
    pub json: Value,
}

impl Test {
    pub fn new() -> Self {
        let (dir, server) = (Dir::new(), Server::new());
        let folder = Folder::new(dir.0.join("mojang"));
        let mut test = Self { dir, server, folder, json: Value::Null };
        let client = test.server.file("/client.jar", b"client");
        let index = test.index(b"{\"objects\": {}}");
        let log = test.log(b"<Configuration/>");
        let lwjgl = test.server.file("/lwjgl.jar", b"lwjgl");
        let mut artifact = lwjgl.clone();
        artifact["path"] = json!("org/lwjgl/lwjgl/3/lwjgl-3-natives-linux.jar");
        test.json = json!({
            "id": "26.9",
            "type": "release",
            "mainClass": "main.Main",
            "javaVersion": { "component": "java-runtime-x", "majorVersion": 25 },
            "arguments": { "game": ["--version", "${version_name}"], "jvm": ["-cp", "${classpath}"] },
            "libraries": [{
                "name": "org.lwjgl:lwjgl:3:natives-linux",
                "downloads": { "artifact": artifact },
            }],
            "downloads": { "client": client },
            "assetIndex": index,
            "logging": { "client": log },
        });
        test
    }

    pub fn index(&self, contents: &[u8]) -> Value {
        let mut index = self.server.file("/index.json", contents);
        index["id"] = json!("30");
        index["totalSize"] = json!(0);
        index
    }

    pub fn log(&self, contents: &[u8]) -> Value {
        let mut file = self.server.file("/log.xml", contents);
        file["id"] = json!("client.xml");
        json!({ "argument": "-Dlog4j.configurationFile=${path}", "file": file })
    }

    /// With the version JSON as it is now.
    pub fn game(&self) -> GameFiles {
        let json = self.json.to_string();
        self.server.file("/26.9.json", json.as_bytes());
        let entry = Entry {
            id: "26.9".parse().unwrap(),
            kind: VersionKind::Release,
            url: format!("{}/26.9.json", self.server.base),
            sha1: sha1(json.as_bytes()),
            release_time: Timestamp::UNIX_EPOCH,
        };
        GameFiles {
            folder: self.folder.clone(),
            platform: LINUX,
            side: Side::Client,
            entry,
            profile: None,
        }
    }
}

/// Runs something that prepares a launch, and gives back which steps had files
/// to download.
pub fn prepare<T>(
    f: impl FnOnce(&mut LaunchCtx) -> Result<T, LaunchError>,
) -> (Result<T, LaunchError>, Vec<(Step, usize)>) {
    let (result, seen) = prepare_with(Check::Quick, f);
    (result, seen.steps)
}

/// What preparing a launch told.
#[derive(Debug, Default)]
pub struct Seen {
    /// Which steps had files to download, and how many.
    pub steps: Vec<(Step, usize)>,
    pub damaged: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
    pub unreplaced: Vec<PathBuf>,
    /// How many files each step read, in turn.
    pub checked: Vec<(Step, usize)>,
}

pub fn prepare_with<T>(
    check: Check<'_>,
    f: impl FnOnce(&mut LaunchCtx) -> Result<T, LaunchError>,
) -> (Result<T, LaunchError>, Seen) {
    let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
    let (net, cancel) = (Client::new(config), Cancel::new());
    let (mut seen, mut finished) = (Seen::default(), 0);
    let mut on_event = |event| match event {
        LaunchEvent::Downloading { step, files, .. } => seen.steps.push((step, files)),
        LaunchEvent::Download(Event::Finished { .. }) => finished += 1,
        LaunchEvent::Download(_) => {}
        LaunchEvent::Checking { step, done, of } => {
            if done == of {
                seen.checked.push((step, of));
            }
        }
        LaunchEvent::Damaged { path, .. } => seen.damaged.push(path),
        LaunchEvent::Missing { path, .. } => seen.missing.push(path),
        LaunchEvent::Unreplaced { path, .. } => seen.unreplaced.push(path),
    };
    let mut ctx = LaunchCtx { net: &net, cancel: &cancel, on_event: &mut on_event, check };
    let result = f(&mut ctx);
    if result.is_ok() {
        let unreplaced = seen.unreplaced.len();
        assert_eq!(finished + unreplaced, seen.steps.iter().map(|(_, files)| files).sum::<usize>());
    }
    (result, seen)
}
