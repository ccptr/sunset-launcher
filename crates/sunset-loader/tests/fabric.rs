// SPDX-License-Identifier: GPL-2.0-or-later
//! Recorded answers, the lists shortened, from a local server.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sunset_loader::*;
use sunset_mojang::{Arch, Folder, Os, Platform, VersionInfo, select};
use sunset_net::{Cancel, Checksum, Client, Config, Error, download_all};
use sunset_types::GameVersionId;
use sunset_types::Side;

const LINUX: Platform = Platform { os: Os::Linux, arch: Arch::X86_64, version: None };
const FABRIC_MAVEN: &str = "https://maven.fabricmc.net";
const PROFILE_26_1: &str = "/versions/loader/26.1/0.20.1/profile/json";

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".json"))
    };
}

fn id(s: &str) -> GameVersionId {
    s.into()
}

fn version(json: &str) -> VersionInfo {
    VersionInfo::parse(json.as_bytes()).unwrap()
}

fn version_26_1() -> VersionInfo {
    version(include_str!("../../sunset-mojang/tests/fixtures/26.1.json"))
}

/// Answers by path, and with 404 to everything else. Fabric's Maven is there too.
struct Server {
    base: String,
    answers: Arc<Mutex<BTreeMap<String, (u16, String)>>>,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answers: Arc<Mutex<BTreeMap<String, (u16, String)>>> = Arc::default();
        let paths: Arc<Mutex<Vec<String>>> = Arc::default();
        let (all, seen) = (answers.clone(), paths.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while reader.read_line(&mut head).unwrap_or(0) > 2 {}
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let answer = all.lock().unwrap().get(&path).cloned();
                let (code, body) = answer.unwrap_or((404, String::new()));
                seen.lock().unwrap().push(path);
                let length = body.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
                );
            }
        });
        Self { base, answers, paths }
    }

    fn answer(&self, path: &str, code: u16, body: &str) {
        let body = body.replace(FABRIC_MAVEN, &self.base);
        self.answers.lock().unwrap().insert(path.to_owned(), (code, body));
    }

    fn fabric(&self) -> Fabric {
        let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
        Fabric::with_base(Client::new(config), &self.base)
    }

    fn paths(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }
}

/// Where the loader is in the Maven repository.
fn jar(version: &str) -> String {
    format!("/net/fabricmc/fabric-loader/{version}/fabric-loader-{version}.jar")
}

fn sha512(c: char) -> Checksum {
    Checksum::Sha512(format!("sha512:{}", c.to_string().repeat(128)).parse().unwrap())
}

/// With everything 26.1's profile needs.
fn server_26_1() -> Server {
    let server = Server::new();
    server.answer(PROFILE_26_1, 200, fixture!("profile-26.1"));
    server.answer(&format!("{}.sha512", jar("0.20.1")), 200, &"a".repeat(128));
    server
}

fn profile_26_1(server: &Server) -> Profile {
    server.fabric().profile(&id("26.1"), "0.20.1", Side::Client).unwrap().unwrap()
}

fn names(profile: &Profile) -> Vec<String> {
    profile.libraries.iter().map(|l| l.name.to_string()).collect()
}

#[test]
fn versions() {
    let server = Server::new();
    server.answer("/versions/game", 200, fixture!("games"));
    server.answer("/versions/loader", 200, fixture!("loaders"));
    let found = server.fabric().versions().unwrap();
    let listed: Vec<(&str, bool)> =
        found.for_game(&id("26.1")).iter().map(|l| (l.version.as_str(), l.stable)).collect();
    assert_eq!(
        listed,
        [("0.20.1", true), ("0.20.0", false), ("0.19.5", false), ("0.4.8+build.155", false)]
    );
    assert_eq!(found.for_game(&id("1.14 Pre-Release 1")).len(), 4, "named as Mojang does");
    for game in ["1.13.2", "27.1", ""] {
        assert!(found.for_game(&id(game)).is_empty(), "{game}");
    }
    let kept = serde_json::to_string(&found).unwrap();
    assert_eq!(serde_json::from_str::<FabricVersions>(&kept).unwrap(), found);
}

#[test]
fn a_profile() {
    let server = server_26_1();
    let profile = profile_26_1(&server);
    assert_eq!(profile.main_class, "net.fabricmc.loader.impl.launch.knot.KnotClient");
    assert!(profile.game_arguments.is_empty());
    assert_eq!(
        profile.jvm_arguments,
        [
            "-XX:+UnlockDiagnosticVMOptions",
            "-XX:-UseBASE64Intrinsics",
            "-DFabricMcEmu= net.minecraft.client.main.Main ",
        ]
    );
    assert_eq!(
        names(&profile),
        [
            "org.ow2.asm:asm:9.10.1",
            "org.ow2.asm:asm-analysis:9.10.1",
            "org.ow2.asm:asm-commons:9.10.1",
            "org.ow2.asm:asm-tree:9.10.1",
            "org.ow2.asm:asm-util:9.10.1",
            "net.fabricmc:sponge-mixin:0.17.5+mixin.0.8.7",
            "net.fabricmc:fabric-loader:0.20.1",
        ]
    );
    let asm = &profile.libraries[0];
    assert_eq!(asm.url, format!("{}/org/ow2/asm/asm/9.10.1/asm-9.10.1.jar", server.base));
    assert_eq!(asm.size, Some(126151));
    assert!(matches!(asm.checksum, Checksum::Sha512(h) if h.to_hex().starts_with("8db6efa3")));
    // The only one whose checksum had to be fetched.
    let loader = &profile.libraries[6];
    assert_eq!((loader.checksum, loader.size), (sha512('a'), None));
    assert_eq!(server.paths(), [PROFILE_26_1.to_owned(), format!("{}.sha512", jar("0.20.1"))]);
}

#[test]
fn a_server_profile() {
    let server = Server::new();
    let path = "/versions/loader/26.1/0.20.1/server/json";
    server.answer(path, 200, fixture!("server-26.1"));
    server.answer(&format!("{}.sha512", jar("0.20.1")), 200, &"a".repeat(128));
    let profile = server.fabric().profile(&id("26.1"), "0.20.1", Side::Server).unwrap().unwrap();
    assert_eq!(profile.main_class, "net.fabricmc.loader.impl.launch.knot.KnotServer");
    assert_eq!(
        profile.jvm_arguments,
        ["-XX:+UnlockDiagnosticVMOptions", "-XX:-UseBASE64Intrinsics"]
    );
    assert_eq!(names(&profile), names(&profile_26_1(&server_26_1())), "the same libraries");
    assert_eq!(server.paths()[0], path);
}

#[test]
fn versions_before_26_1_have_intermediary() {
    let server = Server::new();
    server.answer("/versions/loader/1.14/0.20.1/profile/json", 200, fixture!("profile-1.14"));
    let intermediary = "/net/fabricmc/intermediary/1.14/intermediary-1.14.jar.sha512";
    server.answer(intermediary, 200, &"b".repeat(128));
    server.answer(&format!("{}.sha512", jar("0.20.1")), 200, &"a".repeat(128));
    let profile = server.fabric().profile(&id("1.14"), "0.20.1", Side::Client).unwrap().unwrap();
    let found = profile.libraries.iter().find(|l| l.name.artifact == "intermediary").unwrap();
    assert_eq!(found.checksum, sha512('b'));
}

#[test]
fn old_files_only_have_a_sha1() {
    let server = Server::new();
    let path = "/versions/loader/1.14/0.4.8%2Bbuild.155/profile/json";
    server.answer(path, 200, fixture!("profile-1.14-old"));
    let fabric = server.fabric();
    let fetch = || fabric.profile(&id("1.14"), "0.4.8+build.155", Side::Client);
    // Without any checksum there is no profile.
    let error = fetch().unwrap_err();
    assert!(matches!(&error, LoaderError::Net(e) if e.is_not_found()), "{error}");
    let raw: Value = serde_json::from_str(fixture!("profile-1.14-old")).unwrap();
    for library in raw["libraries"].as_array().unwrap() {
        let name: sunset_mojang::Coordinate =
            serde_json::from_value(library["name"].clone()).unwrap();
        let path = format!("/{}.sha1", name.path()).replace('+', "%2B");
        server.answer(&path, 200, &format!("{}  a.jar\n", "c".repeat(40)));
    }
    let profile = fetch().unwrap().unwrap();
    assert_eq!(profile.libraries.len(), 12);
    let sha1 = Checksum::Sha1("c".repeat(40).parse().unwrap());
    assert!(profile.libraries.iter().all(|l| l.checksum == sha1 && l.size.is_none()));
}

#[test]
fn only_a_missing_checksum_is_looked_for_elsewhere() {
    let server = server_26_1();
    let jar = jar("0.20.1");
    server.answer(&format!("{jar}.sha1"), 200, &"c".repeat(40));
    let fetch = || server.fabric().profile(&id("26.1"), "0.20.1", Side::Client).unwrap_err();
    server.answer(&format!("{jar}.sha512"), 403, "");
    assert!(matches!(fetch(), LoaderError::Net(Error::Status { code: 403, .. })));
    for body in ["", "<html>", &"a".repeat(127)] {
        server.answer(&format!("{jar}.sha512"), 200, body);
        let error = fetch();
        assert!(
            matches!(&error, LoaderError::BadChecksum { url } if url.ends_with(".jar.sha512")),
            "{error}"
        );
    }
    assert!(!server.paths().iter().any(|p| p.ends_with(".sha1")));
}

#[test]
fn versions_fabric_does_not_have() {
    let server = Server::new();
    let path = "/versions/loader/1.13.2/0.20.1/profile/json";
    server.answer(path, 400, "no mappings version found for 1.13.2");
    let fabric = server.fabric();
    assert_eq!(fabric.profile(&id("1.13.2"), "0.20.1", Side::Client).unwrap(), None);
    assert_eq!(server.paths().len(), 1);
    // These would be other addresses.
    for (game, loader) in [("26.1", ".."), ("..", "0.20.1"), ("a/b", "0.20.1"), ("26.1", "")] {
        assert_eq!(fabric.profile(&id(game), loader, Side::Client).unwrap(), None);
    }
    assert_eq!(server.paths().len(), 1);
    server.answer(path, 501, "");
    assert!(fabric.profile(&id("1.13.2"), "0.20.1", Side::Client).is_err());
}

#[test]
fn a_profile_must_be_for_the_game_version() {
    let server = server_26_1();
    server.answer(PROFILE_26_1, 200, fixture!("profile-1.14"));
    let error = server.fabric().profile(&id("26.1"), "0.20.1", Side::Client).unwrap_err();
    assert!(matches!(&error, LoaderError::OtherGame { got, .. } if got == "1.14"), "{error}");
}

#[test]
fn profiles_can_not_write_elsewhere() {
    let server = server_26_1();
    for name in ["a:../..:1", "a/..:b:1", "a:b"] {
        let mut json: Value = serde_json::from_str(fixture!("profile-26.1")).unwrap();
        json["libraries"][0]["name"] = json!(name);
        server.answer(PROFILE_26_1, 200, &json.to_string());
        let error = server.fabric().profile(&id("26.1"), "0.20.1", Side::Client).unwrap_err();
        assert!(matches!(error, LoaderError::Net(Error::Json { .. })), "{name}");
    }
}

#[test]
fn names_with_spaces_and_libraries_without_an_address() {
    let server = server_26_1();
    let mut json: Value = serde_json::from_str(fixture!("profile-26.1")).unwrap();
    json["inheritsFrom"] = json!("1.14 Pre-Release 1");
    let libraries = json["libraries"].as_array_mut().unwrap();
    libraries[0]["name"] = json!("net.fabricmc:intermediary:1.14 Pre-Release 1");
    libraries[1].as_object_mut().unwrap().remove("url");
    let path = "/versions/loader/1.14%20Pre-Release%201/0.20.1/profile/json";
    server.answer(path, 200, &json.to_string());
    let profile = server
        .fabric()
        .profile(&id("1.14 Pre-Release 1"), "0.20.1", Side::Client)
        .unwrap()
        .unwrap();
    let file = "1.14%20Pre-Release%201/intermediary-1.14%20Pre-Release%201.jar";
    let expected = format!("{}/net/fabricmc/intermediary/{file}", server.base);
    assert_eq!(profile.libraries[0].url, expected);
    let mojang = "https://libraries.minecraft.net/org/ow2/asm/asm-analysis/9.10.1/";
    assert!(profile.libraries[1].url.starts_with(mojang));
}

#[test]
fn can_be_kept_for_when_there_is_no_network() {
    let server = server_26_1();
    let profile = profile_26_1(&server);
    let kept = serde_json::to_string(&profile).unwrap();
    assert_eq!(serde_json::from_str::<Profile>(&kept).unwrap(), profile);
}

#[test]
fn changes_a_version() {
    let server = server_26_1();
    let profile = profile_26_1(&server);
    let vanilla = version_26_1();
    let mut version = vanilla.clone();
    profile.apply(&mut version);
    assert_eq!(version.main_class, profile.main_class);
    assert_eq!((&version.id, &version.downloads), (&vanilla.id, &vanilla.downloads));
    // The loader's come first, and everything that was there is still there.
    let before = vanilla.libraries(&LINUX).classpath;
    let after = version.libraries(&LINUX).classpath;
    assert_eq!(after[0].path.as_str(), "org/ow2/asm/asm/9.10.1/asm-9.10.1.jar");
    assert_eq!(after[7..], before[..]);
    let jvm = |v: &VersionInfo| -> Vec<String> {
        select(&v.arguments.jvm, &LINUX, &[]).into_iter().map(str::to_owned).collect()
    };
    assert_eq!(jvm(&version), [jvm(&vanilla), profile.jvm_arguments].concat());
    assert_eq!(version.arguments.game, vanilla.arguments.game);
}

#[test]
fn the_loaders_jars_are_checked_like_any_other() {
    let server = server_26_1();
    let mut version = version_26_1();
    let before = version.jars(&LINUX, &Folder::new("m")).len();
    profile_26_1(&server).apply(&mut version);
    let files = version.jars(&LINUX, &Folder::new("m"));
    assert_eq!(files.len(), before + 7);
    assert!(files.iter().all(|f| f.checksum.is_some()));
    let to = Path::new("m/libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar");
    let loader = files.iter().find(|f| f.to == to).unwrap();
    assert_eq!((loader.checksum, loader.size), (Some(sha512('a')), None));
}

#[test]
fn its_libraries_replace_other_versions() {
    let server = server_26_1();
    let profile = profile_26_1(&server);
    let mut json: Value =
        serde_json::from_str(include_str!("../../sunset-mojang/tests/fixtures/26.1.json")).unwrap();
    let libraries = json["libraries"].as_array_mut().unwrap();
    let mut add = |name: &str| {
        let mut library = libraries[0].clone();
        let coordinate: sunset_mojang::Coordinate = name.parse().unwrap();
        library["name"] = json!(name);
        library["downloads"]["artifact"]["path"] = json!(coordinate.path().as_str());
        libraries.push(library);
    };
    add("org.ow2.asm:asm:9.6");
    add("org.ow2.asm:asm:9.6:natives-linux");
    add("org.ow2.asm:asm-other:9.6");
    let mut version = version(&json.to_string());
    profile.apply(&mut version);
    let asm: Vec<String> = version
        .libraries
        .iter()
        .map(|l| l.name.to_string())
        .filter(|n| n.starts_with("org.ow2.asm:asm:") || n.contains("asm-other"))
        .collect();
    assert_eq!(
        asm,
        [
            "org.ow2.asm:asm:9.10.1",
            "org.ow2.asm:asm:9.6:natives-linux",
            "org.ow2.asm:asm-other:9.6"
        ]
    );
}

/// Against the real API: `cargo test -p sunset-loader -- --ignored`. Downloads
/// every jar of new loaders and old ones. Set `SUNSET_TEST_USER_AGENT` to say
/// who's asking some other way.
#[test]
#[ignore = "uses the network"]
fn live() {
    let mut config = Config::default();
    if let Ok(agent) = std::env::var("SUNSET_TEST_USER_AGENT") {
        config.user_agent = agent;
    }
    let net = Client::new(config);
    let fabric = Fabric::new(net.clone());
    let versions = fabric.versions().unwrap();
    let newest = versions.for_game(&id("26.1")).iter().find(|l| l.stable).unwrap();
    assert!(versions.for_game(&id("1.13.2")).is_empty());
    assert_eq!(fabric.profile(&id("1.13.2"), &newest.version, Side::Client).unwrap(), None);
    assert_eq!(fabric.profile(&id("1.14"), "9.9.9", Side::Client).unwrap(), None);
    let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sunset-loader-{}", std::process::id()));
    let folder = Folder::new(&place);
    for (game, loader) in [
        ("26.1", newest.version.as_str()),
        ("1.14 Pre-Release 1", &newest.version),
        ("1.18.2", "0.14.6"),
        ("1.14", "0.4.8+build.155"),
    ] {
        let profile = fabric.profile(&id(game), loader, Side::Client).unwrap().unwrap();
        let mut version = version_26_1();
        version.libraries.clear();
        profile.apply(&mut version);
        let found = version.libraries(&LINUX);
        let jars: Vec<_> = found.classpath.iter().map(|f| f.download(&folder)).collect();
        assert_eq!(jars.len(), profile.libraries.len());
        let done = download_all(&net, &jars, &Cancel::new(), |_| {});
        assert_eq!(done.map(|d| d.len()).map_err(|e| e.to_string()), Ok(jars.len()), "{game}");
    }
    std::fs::remove_dir_all(place).unwrap();
}
