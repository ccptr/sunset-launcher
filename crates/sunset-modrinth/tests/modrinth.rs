// SPDX-License-Identifier: GPL-2.0-or-later
//! Recorded responses (shortened, and without their authors), replayed by a
//! local server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sunset_modrinth::*;
use sunset_net::{Checksum, Client, Config, Error};
use sunset_types::*;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".json"))
    };
}

/// Answers every request with the same thing, and remembers them.
struct Server {
    base: String,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl Server {
    fn new(code: u16, body: impl Into<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v2", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (seen, body) = (requests.clone(), body.into());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                answer(stream.unwrap(), code, &body, &seen);
            }
        });
        Self { base, requests }
    }

    fn modrinth(&self) -> Modrinth {
        let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
        Modrinth::with_base(Client::new(config), &self.base)
    }

    /// Each request's path and query, decoded, with its body.
    fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }

    fn only_request(&self) -> String {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        requests[0].0.clone()
    }
}

fn answer(mut stream: TcpStream, code: u16, body: &str, seen: &Mutex<Vec<(String, String)>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while reader.read_line(&mut head).unwrap() > 2 {}
    let length = head.to_lowercase().lines().find_map(|line| {
        line.strip_prefix("content-length: ").map(|n| n.trim().parse::<usize>().unwrap())
    });
    let mut sent = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut sent).unwrap();
    let target = head.split(' ').nth(1).unwrap().trim_start_matches("/v2");
    // Before answering, so that it's there once the client has its answer.
    seen.lock().unwrap().push((decode(target), String::from_utf8(sent).unwrap()));
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
    )
    .unwrap();
}

fn decode(s: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = s.as_bytes();
    while let Some((&b, after)) = rest.split_first() {
        rest = after;
        bytes.push(match b {
            b'%' => {
                let hex = std::str::from_utf8(&rest[..2]).unwrap();
                rest = &rest[2..];
                u8::from_str_radix(hex, 16).unwrap()
            }
            b => b,
        });
    }
    String::from_utf8(bytes).unwrap()
}

fn read(body: &str) -> Vec<Version> {
    let server = Server::new(200, body);
    server.modrinth().versions("sodium", &Filter::default()).unwrap().unwrap()
}

/// A version like the recorded one, with some of it changed.
fn changed(change: Value) -> Vec<Version> {
    let mut list: Vec<Value> = serde_json::from_str(fixture!("sodium")).unwrap();
    list.truncate(1);
    for (name, value) in change.as_object().unwrap() {
        match value {
            Value::Null => drop(list[0].as_object_mut().unwrap().remove(name)),
            value => list[0][name] = value.clone(),
        }
    }
    read(&Value::from(list).to_string())
}

fn modrinth(id: &str) -> ModKey {
    ModKey::Modrinth(id.to_owned())
}

#[test]
fn a_version() {
    let versions = read(fixture!("sodium"));
    let numbers: Vec<&str> = versions.iter().map(|v| v.version.number.as_str()).collect();
    assert_eq!(
        numbers,
        ["mc26.3-0.9.4-beta.2-fabric", "mc26.3-0.9.4-beta.1-fabric", "mc26.3-0.9.3-fabric"]
    );
    let raw: Value = serde_json::from_str(fixture!("sodium")).unwrap();
    let file = &raw[2]["files"][0];
    let hash = FileHash::from_hex(file["hashes"]["sha512"].as_str().unwrap()).unwrap();
    let v = &versions[2];
    assert_eq!(v.project, modrinth("AANobbMI"));
    assert_eq!(v.title, raw[2]["name"].as_str().unwrap());
    assert_eq!(
        v.version,
        ModVersion {
            id: "tFcTKXDx".into(),
            number: "mc26.3-0.9.3-fabric".to_owned(),
            channel: Channel::Release,
            published: raw[2]["date_published"].as_str().unwrap().parse().unwrap(),
            game_versions: vec!["26.3".into()],
            loaders: vec![Loader::Fabric],
            requires: vec![],
            sides: Sides { client: Support::Required, server: Support::Unsupported },
            file: Some(hash),
            file_name: Some("sodium-fabric-0.9.3+mc26.3.jar".parse().unwrap()),
            manual_download: false,
            jar: Jar::Unread,
        }
    );
    assert_eq!(
        v.file,
        RemoteFile {
            url: file["url"].as_str().unwrap().to_owned(),
            name: "sodium-fabric-0.9.3+mc26.3.jar".parse().unwrap(),
            size: file["size"].as_u64().unwrap(),
            hash,
        }
    );
    assert_eq!(versions[0].version.channel, Channel::Beta);
}

#[test]
fn how_its_file_is_downloaded() {
    let v = read(fixture!("sodium")).remove(0);
    let download = v.file.download("to/here".into());
    assert_eq!(download.urls, [v.file.url]);
    assert_eq!(download.to.to_str(), Some("to/here"));
    assert_eq!(download.checksum, Some(Checksum::Sha512(v.file.hash)));
    assert_eq!(download.size, Some(v.file.size));
}

#[test]
fn what_it_requires() {
    let versions = read(fixture!("iris"));
    assert_eq!(versions[0].version.requires, [modrinth("AANobbMI")]);
    let dep = |kind: &str, project: Option<&str>| json!({"project_id": project, "version_id": null, "file_name": "x.jar", "dependency_type": kind});
    let versions = changed(json!({"dependencies": [
        dep("required", Some("aaaa")),
        dep("optional", Some("bbbb")),
        dep("incompatible", Some("cccc")),
        dep("embedded", Some("dddd")),
        dep("something-new", Some("eeee")),
        dep("required", None),
        dep("required", Some("ffff")),
        dep("required", Some("aaaa")),
    ]}));
    assert_eq!(versions[0].version.requires, [modrinth("aaaa"), modrinth("ffff")]);
    assert_eq!(changed(json!({"dependencies": null}))[0].version.requires, []);
}

#[test]
fn where_it_runs() {
    use Support::*;
    for (environment, client, server) in [
        ("client_only", Required, Unsupported),
        ("client_only_server_optional", Required, Optional),
        ("client_and_server", Required, Required),
        // Must never look like it only concerns the client.
        ("singleplayer_only", Required, Required),
        ("server_only", Optional, Required),
        ("server_only_client_optional", Optional, Required),
        ("dedicated_server_only", Unsupported, Required),
        ("client_or_server", Optional, Optional),
        ("client_or_server_prefers_both", Optional, Optional),
        ("unknown", Unknown, Unknown),
        ("something_new", Unknown, Unknown),
    ] {
        let versions = changed(json!({ "environment": environment }));
        assert_eq!(versions[0].version.sides, Sides { client, server }, "{environment}");
    }
    assert_eq!(changed(json!({"environment": null}))[0].version.sides, Sides::default());
}

#[test]
fn channels() {
    for (kind, channel) in [
        ("release", Channel::Release),
        ("beta", Channel::Beta),
        ("alpha", Channel::Alpha),
        // Not trusted to be stable.
        ("something-new", Channel::Alpha),
    ] {
        assert_eq!(changed(json!({ "version_type": kind }))[0].version.channel, channel);
    }
}

#[test]
fn loaders() {
    let loaders = |names: &[&str]| changed(json!({ "loaders": names }))[0].version.loaders.clone();
    assert_eq!(loaders(&["quilt", "fabric"]), [Loader::Fabric]);
    assert_eq!(loaders(&["neoforge", "fabric", "forge"]), [Loader::Fabric, Loader::NeoForge]);
    assert_eq!(loaders(&["quilt"]), []);
    assert_eq!(loaders(&["datapack"]), []);
}

#[test]
fn old_pre_releases_get_mojangs_names() {
    let versions = read(fixture!("pre-release"));
    assert_eq!(versions[0].version.game_versions, ["1.14 Pre-Release 1".into()]);
    // Its only file isn't marked as the main one.
    assert_eq!(versions[0].file.name.as_str(), "fabric-0.2.7%2Bbuild.122.jar");
}

#[test]
fn the_main_file() {
    let versions = read(fixture!("sodium-two-files"));
    assert_eq!(versions[0].file.name.as_str(), "sodium-fabric-mc1.20-0.4.10+build.27.jar");
    let mut raw: Vec<Value> = serde_json::from_str(fixture!("sodium-two-files")).unwrap();
    raw[0]["files"].as_array_mut().unwrap().reverse();
    let versions = read(&Value::from(raw.clone()).to_string());
    assert_eq!(versions[0].file.name.as_str(), "sodium-fabric-mc1.20-0.4.10+build.27.jar");
    raw[0]["files"][1]["primary"] = false.into();
    let versions = read(&Value::from(raw.clone()).to_string());
    assert_eq!(versions[0].file.name.as_str(), "sodium-fabric-mc1.20-0.4.10+build.27-sources.jar");
    for file in raw[0]["files"].as_array_mut().unwrap() {
        file.as_object_mut().unwrap().remove("primary");
    }
    let versions = read(&Value::from(raw).to_string());
    assert_eq!(versions[0].file.name.as_str(), "sodium-fabric-mc1.20-0.4.10+build.27-sources.jar");
}

#[test]
fn versions_without_a_usable_file_are_left_out() {
    let file = |name: &str, hash: Value| json!([{"hashes": {"sha512": hash}, "url": "https://example.com", "filename": name, "primary": true, "size": 1}]);
    let hash = "0".repeat(128);
    assert_eq!(changed(json!({"files": file("a.jar", hash.as_str().into())})).len(), 1);
    assert_eq!(changed(json!({"files": []})), []);
    assert_eq!(changed(json!({"files": file("a.jar", Value::Null)})), []);
    assert_eq!(changed(json!({"files": file("a.jar", "12".into())})), []);
    assert_eq!(changed(json!({"files": file("../a.jar", hash.as_str().into())})), []);
}

#[test]
fn resource_and_shader_packs() {
    for body in [fixture!("resource-pack"), fixture!("shader-pack")] {
        let v = read(body).remove(0);
        assert_eq!(v.version.loaders, []);
        assert!(v.version.game_versions.contains(&"26.3".into()));
        assert_eq!(v.pack(), None, "not a modpack");
    }
}

#[test]
fn packs() {
    let versions = read(fixture!("pack-fabric"));
    for v in &versions {
        let pack = v.pack().unwrap();
        assert_eq!(pack.loaders, [Loader::Fabric]);
        assert_eq!(v.version.requires, [], "its mods are in the pack");
    }
    let v = &versions[1];
    assert_eq!(
        v.pack().unwrap(),
        PackVersion {
            id: "NFvjp3ez".into(),
            number: "6.2".to_owned(),
            channel: Channel::Release,
            published: v.version.published,
            game_versions: vec!["1.21.11".into()],
            loaders: vec![Loader::Fabric],
            manual_download: false,
            contents: None,
        }
    );
}

#[test]
fn a_vanilla_pack_has_no_loaders() {
    let pack = read(fixture!("pack-vanilla"))[0].pack().unwrap();
    assert_eq!(pack.loaders, []);
}

#[test]
fn a_pack_for_another_loader_is_not_vanilla() {
    let versions = read(fixture!("packs-forge-neoforge"));
    assert_eq!(versions[0].version.loaders, []);
    assert_eq!(versions[0].pack(), None);
    assert_eq!(versions[1].pack().unwrap().loaders, [Loader::NeoForge]);
    let mixed = |loaders: &[&str]| {
        let file = json!([{"hashes": {"sha512": "0".repeat(128)}, "url": "https://example.com", "filename": "a.mrpack", "primary": true, "size": 1}]);
        changed(json!({ "loaders": loaders, "files": file })).remove(0).pack()
    };
    assert_eq!(mixed(&["minecraft", "quilt"]), None);
    assert_eq!(mixed(&["something-new"]), None);
    assert!(mixed(&["mrpack", "minecraft"]).is_some());
    assert_eq!(mixed(&["forge", "neoforge"]).unwrap().loaders, [Loader::NeoForge]);
}

#[test]
fn asks_for_versions() {
    let ask = |filter: &Filter| {
        let server = Server::new(200, "[]");
        assert_eq!(server.modrinth().versions("sodium", filter).unwrap(), Some(vec![]));
        server.only_request()
    };
    assert_eq!(ask(&Filter::default()), "/project/sodium/version?include_changelog=false");
    let filter = Filter {
        loader: Some(Loader::NeoForge),
        games: vec!["26.3".into(), "1.14 Pre-Release 1".into()],
    };
    assert_eq!(
        ask(&filter),
        "/project/sodium/version?include_changelog=false&loaders=[\"neoforge\"]\
         &game_versions=[\"26.3\",\"1.14-pre1\"]"
    );
}

#[test]
fn a_project() {
    let server = Server::new(200, fixture!("project"));
    let project = server.modrinth().project("sodium").unwrap().unwrap();
    assert_eq!(server.only_request(), "/project/sodium");
    assert_eq!(project.key, modrinth("AANobbMI"));
    assert_eq!((project.slug.as_str(), project.title.as_str()), ("sodium", "Sodium"));
    assert_eq!(project.kind, Kind::Mod);
}

#[test]
fn kinds() {
    for (name, kind) in [
        ("mod", Kind::Mod),
        ("modpack", Kind::Modpack),
        ("resourcepack", Kind::ResourcePack),
        ("shader", Kind::ShaderPack),
        ("plugin", Kind::Other),
    ] {
        let body = fixture!("project").replace("\"mod\"", &format!("\"{name}\""));
        let server = Server::new(200, body);
        assert_eq!(server.modrinth().project("sodium").unwrap().unwrap().kind, kind);
    }
}

#[test]
fn no_such_project() {
    let server = Server::new(404, "");
    assert_eq!(server.modrinth().project("zzzzzzzz9").unwrap(), None);
    assert_eq!(server.modrinth().versions("zzzzzzzz9", &Filter::default()).unwrap(), None);
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn other_errors_are_errors() {
    let server = Server::new(400, fixture!("error"));
    match server.modrinth().project("sodium").unwrap_err() {
        Error::Status { code: 400, message, .. } => {
            assert_eq!(message, "flattening v2 not-found response");
        }
        e => panic!("{e}"),
    }
    server.modrinth().versions("sodium", &Filter::default()).unwrap_err();
    server.modrinth().projects(&["sodium"]).unwrap_err();
    server.modrinth().versions_by_id(&["tFcTKXDx".into()]).unwrap_err();
}

#[test]
fn what_cannot_be_an_id_is_not_asked_about() {
    let server = Server::new(200, fixture!("project"));
    let api = server.modrinth();
    let long = "a".repeat(65);
    for id in ["", "..", "...", "../tag", "a/b", "ab", "a b c", "a?b=c", "sodium#", "ünï", &long]
    {
        assert_eq!(api.project(id).unwrap(), None, "{id}");
        assert_eq!(api.versions(id, &Filter::default()).unwrap(), None, "{id}");
        assert_eq!(api.projects(&[id]).unwrap(), [], "{id}");
    }
    assert!(server.requests().is_empty());
    for id in ["abc", "a-b_c.d", "it's", "(a+b)", "a\"b"] {
        assert!(api.project(id).unwrap().is_some(), "{id}");
    }
}

#[test]
fn several_projects() {
    let server = Server::new(200, fixture!("projects"));
    let found = server.modrinth().projects(&["AANobbMI", "..", "iris", "nopenope1"]).unwrap();
    assert_eq!(server.only_request(), "/projects?ids=[\"AANobbMI\",\"iris\",\"nopenope1\"]");
    let slugs: Vec<&str> = found.iter().map(|p| p.slug.as_str()).collect();
    assert_eq!(slugs, ["iris", "sodium"]);
}

#[test]
fn several_versions() {
    let server = Server::new(200, fixture!("sodium"));
    let found = server.modrinth().versions_by_id(&["tFcTKXDx".into(), "nope".into()]).unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(
        server.only_request(),
        "/versions?ids=[\"tFcTKXDx\",\"nope\"]&include_changelog=false"
    );
}

#[test]
fn many_are_asked_for_in_parts() {
    let server = Server::new(200, "[]");
    let ids: Vec<VersionId> = (0..201).map(|i| format!("id{i:06}").into()).collect();
    server.modrinth().versions_by_id(&ids).unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for id in &ids {
        let name = format!("\"{id}\"");
        assert_eq!(requests.iter().filter(|(path, _)| path.contains(&name)).count(), 1);
    }
    let server = Server::new(200, "{}");
    let hashes: Vec<FileHash> = (0..501u16)
        .map(|i| {
            let [a, b] = i.to_be_bytes();
            FileHash::from_bytes(std::array::from_fn(|i| if i == 0 { a } else { b }))
        })
        .collect();
    server.modrinth().versions_by_hash(&hashes).unwrap();
    let requests = server.requests();
    let sent = |i: usize| -> usize {
        let body: HashMap<String, Value> = serde_json::from_str(&requests[i].1).unwrap();
        body["hashes"].as_array().unwrap().len()
    };
    assert_eq!((requests.len(), sent(0), sent(1)), (2, 500, 1));
}

#[test]
fn nothing_to_ask() {
    let server = Server::new(500, "");
    let api = server.modrinth();
    assert_eq!(api.projects(&[]).unwrap(), []);
    assert_eq!(api.versions_by_id(&[]).unwrap(), []);
    assert!(api.versions_by_hash(&[]).unwrap().is_empty());
    assert!(server.requests().is_empty());
}

#[test]
fn by_hash() {
    let server = Server::new(200, fixture!("hashes"));
    let raw: HashMap<String, Value> = serde_json::from_str(fixture!("hashes")).unwrap();
    let hash = FileHash::from_hex(raw.keys().next().unwrap()).unwrap();
    let other = FileHash::from_bytes([0; 64]);
    let found = server.modrinth().versions_by_hash(&[hash, other]).unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), [&hash]);
    assert_eq!(found[&hash].version.id, "sDssEy9Z".into());
    assert_eq!(found[&hash].version.file, Some(hash));
    let (path, body) = server.requests().remove(0);
    assert_eq!(path, "/version_files");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body, json!({"hashes": [hash.to_hex(), other.to_hex()], "algorithm": "sha512"}));
}

#[test]
fn by_the_hash_of_another_of_its_files() {
    let raw: Vec<Value> = serde_json::from_str(fixture!("sodium-two-files")).unwrap();
    let sources = raw[0]["files"][1]["hashes"]["sha512"].as_str().unwrap();
    let server = Server::new(200, json!({ sources: raw[0] }).to_string());
    let hash = FileHash::from_hex(sources).unwrap();
    let found = server.modrinth().versions_by_hash(&[hash]).unwrap();
    assert!(found[&hash].file.name.as_str().ends_with("-sources.jar"));
    assert_eq!(found[&hash].version.file, Some(hash));
}

#[test]
fn searches() {
    let server = Server::new(200, fixture!("search"));
    let search = Search {
        query: "sodium & co".to_owned(),
        kind: Kind::Mod,
        loader: Some(Loader::Fabric),
        game: Some("1.14 Pre-Release 1".into()),
        offset: 20,
        limit: 500,
    };
    let results = server.modrinth().search(&search).unwrap();
    assert_eq!(
        server.only_request(),
        "/search?query=sodium & co&facets=[[\"all_project_types:mod\"],[\"categories:fabric\"],\
         [\"versions:1.14-pre1\"]]&offset=20&limit=100"
    );
    assert_eq!((results.total, results.hits.len()), (90, 2));
    let hit = &results.hits[0];
    assert_eq!(hit.key, modrinth("AANobbMI"));
    assert_eq!((hit.slug.as_str(), hit.title.as_str()), ("sodium", "Sodium"));
    assert_eq!(hit.kind, Kind::Mod);
    assert_eq!(hit.downloads, 258050739);

    let server = Server::new(200, fixture!("search"));
    let all =
        Search { kind: Kind::Other, loader: None, game: None, offset: 0, limit: 10, ..search };
    server.modrinth().search(&all).unwrap();
    assert!(server.only_request().ends_with("&facets=[]&offset=0&limit=10"));
}

/// Against the real API: `cargo test -p sunset-modrinth -- --ignored`. Set
/// `SUNSET_TEST_USER_AGENT` to say who's asking some other way.
#[test]
#[ignore = "uses the network"]
fn live() {
    let mut config = Config::default();
    if let Ok(agent) = std::env::var("SUNSET_TEST_USER_AGENT") {
        config.user_agent = agent;
    }
    let net = Client::new(config);
    let api = Modrinth::new(net.clone());

    let sodium = api.project("sodium").unwrap().unwrap();
    assert_eq!(sodium.key, modrinth("AANobbMI"));
    assert_eq!(api.project("zzzzzzzz9").unwrap(), None);
    assert_eq!(api.projects(&["AANobbMI", "YL57xq9U", "nopenope1"]).unwrap().len(), 2);

    let filter = Filter { loader: Some(Loader::Fabric), games: vec!["1.21.1".into()] };
    let versions = api.versions("AANobbMI", &filter).unwrap().unwrap();
    assert!(!versions.is_empty());
    for v in &versions {
        assert!(v.version.loaders.contains(&Loader::Fabric), "{v:?}");
        assert!(v.version.game_versions.contains(&"1.21.1".into()), "{v:?}");
    }
    let old = Filter { loader: None, games: vec!["1.14 Pre-Release 1".into()] };
    assert!(!api.versions("P7dR8mSH", &old).unwrap().unwrap().is_empty());

    let newest = &versions[0];
    assert_eq!(
        api.versions_by_id(std::slice::from_ref(&newest.version.id)).unwrap(),
        std::slice::from_ref(newest)
    );
    let found = api.versions_by_hash(&[newest.file.hash, FileHash::from_bytes([0; 64])]).unwrap();
    assert_eq!(found, [(newest.file.hash, newest.clone())].into());

    for (kind, query) in [
        (Kind::Mod, "sodium"),
        (Kind::Modpack, "fabulously"),
        (Kind::ResourcePack, "fresh"),
        (Kind::ShaderPack, "complementary"),
        (Kind::Other, "sodium"),
    ] {
        let query = query.to_owned();
        let search = Search { query, kind, loader: None, game: None, offset: 0, limit: 3 };
        assert_eq!(api.search(&search).unwrap().hits.len(), 3, "{kind:?}");
    }
    let pack = Filter { loader: Some(Loader::Fabric), games: vec![] };
    let packs = api.versions("fabulously-optimized", &pack).unwrap().unwrap();
    assert!(packs.iter().all(|v| v.pack().is_some()));

    let to = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("live/sodium.jar");
    let done = sunset_net::download_all(
        &net,
        &[newest.file.download(to.clone())],
        &sunset_net::Cancel::new(),
        |_| {},
    )
    .unwrap();
    assert_eq!(done[0].hash, newest.file.hash);
    assert_eq!(std::fs::metadata(&to).unwrap().len(), newest.file.size);
    std::fs::remove_file(&to).unwrap();
}
