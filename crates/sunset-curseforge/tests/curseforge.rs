// SPDX-License-Identifier: GPL-2.0-or-later
//! Recorded responses (shortened, and without their authors), replayed by a
//! local server.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sunset_curseforge::*;
use sunset_net::{Checksum, Client, Config};
use sunset_types::*;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".json"))
    };
}

/// A request as the server saw it.
#[derive(Debug, Clone)]
struct Request {
    /// Path and query, decoded, without the base.
    target: String,
    head: String,
    body: String,
}

type Answers = dyn Fn(&str) -> (u16, String) + Send + Sync;

/// Answers each request with what `answers` gives for its target, and
/// remembers them.
struct Server {
    base: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    fn new(answers: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let answers: Arc<Answers> = Arc::new(answers);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                answer(stream.unwrap(), &*answers, &seen);
            }
        });
        Self { base, requests }
    }

    /// One answer for every path, the query left out.
    fn routes(routes: &[(&str, &'static str)]) -> Self {
        let routes: Vec<(String, &'static str)> =
            routes.iter().map(|(path, body)| ((*path).to_owned(), *body)).collect();
        Self::new(move |target| {
            let path = target.split('?').next().unwrap();
            match routes.iter().find(|(p, _)| p == path) {
                Some((_, body)) => (200, (*body).to_owned()),
                None => (404, "{\"errorMessage\": \"nothing here\"}".to_owned()),
            }
        })
    }

    fn api(&self) -> CurseForge {
        let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
        CurseForge::with_base(Client::new(config), &self.base, Key::new("test-key").unwrap())
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    fn targets(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.target).collect()
    }
}

fn answer(mut stream: TcpStream, answers: &Answers, seen: &Mutex<Vec<Request>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while reader.read_line(&mut head).unwrap() > 2 {}
    let length = head.to_lowercase().lines().find_map(|line| {
        line.strip_prefix("content-length: ").map(|n| n.trim().parse::<usize>().unwrap())
    });
    let mut sent = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut sent).unwrap();
    let target = decode(head.split(' ').nth(1).unwrap().trim_start_matches("/v1"));
    let (code, body) = answers(&target);
    // Before answering, so that it's there once the client has its answer.
    let body_sent = String::from_utf8(sent).unwrap();
    seen.lock().unwrap().push(Request { target, head, body: body_sent });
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

fn cf(id: &str) -> ModKey {
    ModKey::CurseForge(id.to_owned())
}

fn fabric_api(files: &'static str) -> Server {
    Server::routes(&[("/mods/306612", fixture!("fabric-api")), ("/mods/306612/files", files)])
}

/// Fabric API's files, like the recorded first one with some of it changed.
fn changed(change: Value) -> Vec<Version> {
    let mut page: Value = serde_json::from_str(fixture!("fabric-api-files")).unwrap();
    let file = &mut page["data"][0];
    for (name, value) in change.as_object().unwrap() {
        match value {
            Value::Null => drop(file.as_object_mut().unwrap().remove(name)),
            value => file[name] = value.clone(),
        }
    }
    page["data"] = json!([file.clone()]);
    page["pagination"] = json!({"index": 0, "pageSize": 50, "resultCount": 1, "totalCount": 1});
    let page: &'static str = page.to_string().leak();
    fabric_api(page).api().versions("306612", &Filter::default()).unwrap().unwrap()
}

#[test]
fn a_file() {
    let server = fabric_api(fixture!("fabric-api-files"));
    let filter = Filter { loader: Some(Loader::Fabric), since: None };
    let versions = server.api().versions("306612", &filter).unwrap().unwrap();
    assert_eq!(versions.len(), 3);
    let raw: Value = serde_json::from_str(fixture!("fabric-api-files")).unwrap();
    let raw = &raw["data"][1];
    let v = &versions[1];
    assert_eq!(v.project, cf("306612"));
    assert_eq!(v.title, raw["displayName"].as_str().unwrap());
    let name: FileName = raw["fileName"].as_str().unwrap().parse().unwrap();
    let id = raw["id"].as_u64().unwrap();
    assert_eq!(
        v.version,
        ModVersion {
            id: id.to_string().into(),
            number: String::new(),
            channel: Channel::Release,
            published: raw["fileDate"].as_str().unwrap().parse().unwrap(),
            game_versions: vec!["26.4".into()],
            loaders: vec![Loader::Fabric],
            requires: Vec::new(),
            sides: Sides { client: Support::Required, server: Support::Required },
            file: None,
            file_name: Some(name.clone()),
            manual_download: false,
            jar: Jar::Unread,
        }
    );
    let sha1: Sha1Hash = raw["hashes"][0]["value"].as_str().unwrap().parse().unwrap();
    assert_eq!(
        v.file,
        RemoteFile {
            url: Some(raw["downloadUrl"].as_str().unwrap().to_owned()),
            page: format!("https://www.curseforge.com/minecraft/mc-mods/fabric-api/download/{id}"),
            name,
            size: raw["fileLength"].as_u64().unwrap(),
            sha1,
        }
    );
    let download = v.file.download("x".into()).unwrap();
    assert_eq!(download.checksum, Some(Checksum::Sha1(sha1)));
    assert_eq!(download.size, Some(v.file.size));
    // The first is a release candidate, tagged as a snapshot and as the release.
    assert_eq!(versions[0].version.channel, Channel::Beta);
    assert_eq!(versions[0].version.game_versions, ["26.4".into()]);

    let targets = server.targets();
    assert_eq!(targets[0], "/mods/306612");
    assert_eq!(targets[1], "/mods/306612/files?pageSize=50&modLoaderType=4&index=0");
    assert_eq!(targets.len(), 2, "{targets:?}");
}

#[test]
fn sends_its_key() {
    let server = fabric_api(fixture!("fabric-api-files"));
    server.api().versions("306612", &Filter::default()).unwrap();
    for request in server.requests() {
        assert!(request.head.contains("x-api-key: test-key\r\n"), "{}", request.head);
    }
    assert_eq!(format!("{:?}", Key::new("test-key").unwrap()), "Key(…)");
    assert_eq!(Key::new(" \n"), None);
}

#[test]
fn a_file_the_user_has_to_download() {
    let server = Server::routes(&[
        ("/mods/448233", fixture!("entityculling")),
        ("/mods/448233/files", fixture!("entityculling-files")),
    ]);
    let versions = server.api().versions("448233", &Filter::default()).unwrap().unwrap();
    let raw: Value = serde_json::from_str(fixture!("entityculling-files")).unwrap();
    // The API gives a URL, but the author doesn't let other programs use it.
    assert!(raw["data"][0]["downloadUrl"].is_string());
    let v = &versions[0];
    assert!(v.version.manual_download);
    assert_eq!(v.file.url, None);
    assert_eq!(v.file.download("x".into()), None);
    let id = raw["data"][0]["id"].as_u64().unwrap();
    assert_eq!(
        v.file.page,
        format!("https://www.curseforge.com/minecraft/mc-mods/entityculling/download/{id}")
    );
    assert_eq!(v.version.requires, [cf("306612")]);
    assert_eq!(v.version.sides, Sides { client: Support::Required, server: Support::Unsupported });

    let project = server.api().project("448233").unwrap().unwrap();
    assert!(!project.distributable);
    assert_eq!(project.kind, Kind::Mod);
}

#[test]
fn a_resource_pack() {
    let server = Server::routes(&[
        ("/mods/453763", fixture!("fresh-animations")),
        ("/mods/453763/files", fixture!("fresh-animations-files")),
    ]);
    let project = server.api().project("453763").unwrap().unwrap();
    assert_eq!(project.kind, Kind::ResourcePack);
    let versions = server.api().versions("453763", &Filter::default()).unwrap().unwrap();
    let v = &versions[0].version;
    assert!(v.loaders.is_empty());
    let games: Vec<&str> = v.game_versions.iter().map(GameVersionId::as_str).collect();
    assert_eq!(games, ["26.1", "26.1.1", "26.1.2", "26.2", "26.3", "26.4"]);
    assert_eq!(v.sides, Sides::default());
    assert!(!server.targets()[1].contains("modLoaderType"));
}

#[test]
fn files_it_cant_use_are_left_out() {
    assert_eq!(changed(json!({})).len(), 1);
    for change in [
        json!({"isAvailable": false}),
        json!({"isAvailable": null}),
        // Rejected, malware, deleted, archived.
        json!({"fileStatus": 5}),
        json!({"fileStatus": 6}),
        json!({"fileStatus": 7}),
        json!({"fileStatus": 8}),
        json!({"isServerPack": true}),
        json!({"hashes": [{"value": "1e592c864e789f90402dffe04ea470e5", "algo": 2}]}),
        json!({"hashes": [{"value": "nope", "algo": 1}]}),
        json!({"fileName": "../mods.jar"}),
        // Another project's.
        json!({"modId": 1}),
    ] {
        assert_eq!(changed(change.clone()), [], "{change}");
    }
}

#[test]
fn what_files_say() {
    let deps = json!([
        {"modId": 1, "relationType": 1},
        {"modId": 2, "relationType": 2},
        {"modId": 3, "relationType": 3},
        {"modId": 3, "relationType": 3},
        {"modId": 4, "relationType": 5},
        {"modId": 5, "relationType": 6},
    ]);
    assert_eq!(changed(json!({"dependencies": deps}))[0].version.requires, [cf("3")]);
    for (kind, channel) in [(1, Channel::Release), (2, Channel::Beta), (3, Channel::Alpha)] {
        assert_eq!(changed(json!({"releaseType": kind}))[0].version.channel, channel);
    }
    let tags = json!(["NeoForge", "fabric", "Forge", "Quilt", "server", "1.21.1", "Java 21"]);
    let v = &changed(json!({"gameVersions": tags}))[0].version;
    assert_eq!(v.loaders, [Loader::Fabric, Loader::NeoForge]);
    assert_eq!(v.game_versions, ["1.21.1".into()]);
    assert_eq!(v.sides, Sides { client: Support::Optional, server: Support::Required });
    let v = &changed(json!({"downloadUrl": null}))[0];
    assert!(v.version.manual_download);
}

/// `total` files, a day apart, newest first, as CurseForge pages them.
fn paged(total: u64) -> Server {
    let template: Value = serde_json::from_str(fixture!("fabric-api-files")).unwrap();
    let template = template["data"][0].clone();
    Server::new(move |target| {
        if target == "/mods/306612" {
            return (200, fixture!("fabric-api").to_owned());
        }
        let (_, index) = target.rsplit_once("&index=").unwrap();
        let index: u64 = index.parse().unwrap();
        let data: Vec<Value> = (index..total.min(index + 50))
            .map(|i| {
                let mut file = template.clone();
                file["id"] = json!(100_000 - i);
                file["fileDate"] = json!(day(i));
                file
            })
            .collect();
        let pagination = json!({
            "index": index, "pageSize": 50, "resultCount": data.len(), "totalCount": total,
        });
        (200, json!({"data": data, "pagination": pagination}).to_string())
    })
}

/// When the `days`th newest file was published.
fn day(days: u64) -> jiff::Timestamp {
    jiff::Timestamp::from_second(2_000_000_000 - 86_400 * days as i64).unwrap()
}

fn indexes(server: &Server) -> Vec<u64> {
    let files = server.targets().into_iter().skip(1);
    files.map(|t| t.rsplit_once("&index=").unwrap().1.parse().unwrap()).collect()
}

#[test]
fn pages_until_the_total() {
    let server = paged(120);
    let versions = server.api().versions("306612", &Filter::default()).unwrap().unwrap();
    let ids: Vec<&str> = versions.iter().map(|v| v.version.id.as_str()).collect();
    assert_eq!(ids.len(), 120);
    assert_eq!((ids[0], ids[119]), ("100000", "99881"));
    assert_eq!(indexes(&server), [0, 50, 100]);

    let server = paged(100);
    assert_eq!(server.api().versions("306612", &Filter::default()).unwrap().unwrap().len(), 100);
    assert_eq!(indexes(&server), [0, 50]);
}

#[test]
fn stops_at_the_page_that_reaches_since() {
    let server = paged(500);
    let filter = Filter { loader: None, since: Some(day(60)) };
    let versions = server.api().versions("306612", &filter).unwrap().unwrap();
    assert_eq!(versions.len(), 100);
    assert_eq!(indexes(&server), [0, 50]);

    // Exactly the last of a page.
    let server = paged(500);
    let filter = Filter { loader: None, since: Some(day(49)) };
    server.api().versions("306612", &filter).unwrap();
    assert_eq!(indexes(&server), [0, 50]);
}

#[test]
fn only_as_deep_as_curseforge_goes() {
    let server = paged(10_100);
    let versions = server.api().versions("306612", &Filter::default()).unwrap().unwrap();
    assert_eq!(versions.len(), 10_000);
    assert_eq!(indexes(&server).last(), Some(&9950));
}

#[test]
fn no_such_project() {
    let server = Server::routes(&[]);
    let api = server.api();
    assert_eq!(api.project("1").unwrap(), None);
    assert_eq!(api.versions("1", &Filter::default()).unwrap(), None);
    // Not even asked about.
    for id in ["", "sodium", "-1", "1.0", "99999999999999999999", "1/files"] {
        assert_eq!(api.project(id).unwrap(), None, "{id}");
    }
    assert_eq!(server.targets(), ["/mods/1", "/mods/1"]);
}

#[test]
fn another_games_project_isnt_one() {
    let mut project: Value = serde_json::from_str(fixture!("fabric-api")).unwrap();
    project["data"]["gameId"] = json!(1);
    let project: &'static str = project.to_string().leak();
    let server = Server::routes(&[("/mods/306612", project)]);
    assert_eq!(server.api().project("306612").unwrap(), None);
}

#[test]
fn a_refusal_says_why() {
    let server = Server::new(|_| (403, "{\"errorMessage\": \"bad key\"}".to_owned()));
    let error = server.api().project("306612").unwrap_err();
    assert!(matches!(&error, sunset_net::Error::Status { code: 403, .. }), "{error}");
    assert!(!format!("{error} {error:?}").contains("test-key"));
}

#[test]
fn by_slug() {
    let server = Server::routes(&[("/mods/search", fixture!("search"))]);
    let found = server.api().project_by_slug("sodium", Kind::Mod).unwrap().unwrap();
    assert_eq!(found.key, cf("394468"));
    assert_eq!(found.title, "Sodium");
    assert_eq!(found.page, "https://www.curseforge.com/minecraft/mc-mods/sodium");
    assert!(found.distributable);
    assert_eq!(server.targets(), ["/mods/search?gameId=432&slug=sodium&classId=6"]);
    // Search may find others; only that slug is it.
    assert_eq!(server.api().project_by_slug("nope", Kind::Other).unwrap(), None);
    assert_eq!(server.targets()[1], "/mods/search?gameId=432&slug=nope");
}

#[test]
fn a_slug_of_any_kind_is_a_mods_first() {
    let mut search: Value = serde_json::from_str(fixture!("search")).unwrap();
    let mut pack = search["data"][0].clone();
    pack["id"] = json!(1);
    pack["classId"] = json!(4471);
    let mod_first = search["data"][0]["classId"] == json!(6);
    search["data"].as_array_mut().unwrap().insert(0, pack);
    let search: &'static str = search.to_string().leak();
    let server = Server::routes(&[("/mods/search", search)]);
    let found = server.api().project_by_slug("sodium", Kind::Other).unwrap().unwrap();
    assert!(mod_first);
    assert_eq!((found.key, found.kind), (cf("394468"), Kind::Mod));
}

#[test]
fn by_ids() {
    let projects = json!({"data": [
        serde_json::from_str::<Value>(fixture!("fabric-api")).unwrap()["data"],
        serde_json::from_str::<Value>(fixture!("entityculling")).unwrap()["data"],
    ]});
    let mut files: Value = serde_json::from_str(fixture!("fabric-api-files")).unwrap();
    let blocked: Value = serde_json::from_str(fixture!("entityculling-files")).unwrap();
    let mut orphan = blocked["data"][0].clone();
    orphan["modId"] = json!(7);
    let list = files["data"].as_array_mut().unwrap();
    list.extend([blocked["data"][0].clone(), orphan]);
    let files: &'static str = json!({"data": files["data"]}).to_string().leak();
    let projects: &'static str = projects.to_string().leak();
    let server = Server::routes(&[("/mods/files", files), ("/mods", projects)]);

    let ids: Vec<VersionId> = ["10273171", "x", "10273171", "1"].map(VersionId::from).into();
    let found = server.api().versions_by_id(&ids).unwrap();
    let keys: Vec<&ModKey> = found.iter().map(|v| &v.project).collect();
    assert_eq!(keys, [&cf("306612"), &cf("306612"), &cf("306612"), &cf("448233")]);
    assert!(found[3].version.manual_download);
    let requests = server.requests();
    assert_eq!(requests[0].target, "/mods/files");
    assert_eq!(requests[0].body, r#"{"fileIds":[1,10273171]}"#);
    assert_eq!(requests[1].target, "/mods");
    assert_eq!(requests[1].body, r#"{"modIds":[7,306612,448233]}"#);

    let server = Server::routes(&[("/mods", projects)]);
    assert_eq!(server.api().projects(&["306612", "nope", "448233"]).unwrap().len(), 2);
    assert_eq!(server.requests()[0].body, r#"{"modIds":[306612,448233]}"#);
}

#[test]
fn by_fingerprints() {
    let mut matches: Value = serde_json::from_str(fixture!("fingerprints")).unwrap();
    // One that wasn't asked about isn't looked up.
    let mut other = matches["data"]["exactMatches"][0].clone();
    other["file"]["id"] = json!(1);
    other["file"]["fileFingerprint"] = json!(7);
    matches["data"]["exactMatches"].as_array_mut().unwrap().push(other);
    let matches: &'static str = matches.to_string().leak();
    let projects: Value = serde_json::from_str(fixture!("fabric-api")).unwrap();
    let projects: &'static str = json!({"data": [projects["data"]]}).to_string().leak();
    let files: Value = serde_json::from_str(fixture!("fabric-api-files")).unwrap();
    let files: &'static str = json!({"data": files["data"]}).to_string().leak();
    let server = Server::routes(&[
        ("/fingerprints/432", matches),
        ("/mods/files", files),
        ("/mods", projects),
    ]);

    let found = server.api().versions_by_fingerprint(&[3830182043, 12345, 12345]).unwrap();
    assert_eq!(found.keys().collect::<Vec<_>>(), [&3830182043]);
    let v = &found[&3830182043];
    assert_eq!((&v.project, v.version.id.as_str()), (&cf("306612"), "10273171"));
    // As the file says, not as the match does: it's out of date.
    assert!(!v.version.manual_download);
    let requests = server.requests();
    assert_eq!(requests[0].body, r#"{"fingerprints":[12345,3830182043]}"#);
    assert_eq!(requests[1].body, r#"{"fileIds":[10273171]}"#);
    assert_eq!(requests.len(), 3);

    let none = r#"{"data": {"isCacheBuilt": true, "exactMatches": null}}"#;
    let server = Server::routes(&[("/fingerprints/432", none)]);
    assert!(server.api().versions_by_fingerprint(&[1]).unwrap().is_empty());
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn searches() {
    let server = Server::routes(&[("/mods/search", fixture!("search"))]);
    let search = Search {
        query: "sodium & co".to_owned(),
        kind: Kind::Mod,
        loader: Some(Loader::Fabric),
        game: Some("26.4".into()),
        offset: 9990,
        limit: 100,
    };
    let results = server.api().search(&search).unwrap();
    assert_eq!(results.hits.len(), 3);
    let hit = &results.hits[0];
    assert_eq!(hit.project.key, cf("394468"));
    assert_eq!(hit.author, "An Author");
    assert!(hit.downloads > 0);
    assert_eq!(
        server.targets(),
        ["/mods/search?gameId=432&searchFilter=sodium & co&sortField=2&sortOrder=desc\
          &classId=6&modLoaderType=4&gameVersion=26.4&index=9950&pageSize=50"]
    );
}

/// Against the real API, with a key in `SUNSET_CURSEFORGE_API_KEY`:
/// `renv -- cargo test -p sunset-curseforge -- --ignored`.
#[test]
#[ignore = "uses the network"]
fn live() {
    let key = std::env::var("SUNSET_CURSEFORGE_API_KEY").expect("a key");
    let api = CurseForge::new(Client::default(), Key::new(&key).unwrap());

    let sodium = api.project_by_slug("sodium", Kind::Mod).unwrap().unwrap();
    assert_eq!(sodium.key, cf("394468"));
    assert_eq!(api.project("394468").unwrap().unwrap(), sodium);
    assert_eq!(api.project("1").unwrap(), None);
    assert_eq!(api.projects(&["394468", "306612", "1"]).unwrap().len(), 2);

    let filter = Filter { loader: Some(Loader::Fabric), since: None };
    let versions = api.versions("306612", &filter).unwrap().unwrap();
    assert!(versions.len() > 1000, "{}", versions.len());
    for v in &versions {
        assert!(v.version.loaders.contains(&Loader::Fabric), "{v:?}");
        assert!(!v.version.manual_download);
    }
    let since = versions[60].version.published;
    let recent = api.versions("306612", &Filter { since: Some(since), ..filter }).unwrap();
    assert_eq!(recent.unwrap().len(), 100);

    let newest = &versions[0];
    let found = api.versions_by_id(&[newest.version.id.clone(), "1".into()]).unwrap();
    assert_eq!(found, std::slice::from_ref(newest));

    // Its author doesn't let launchers download it.
    let culling = api.versions("448233", &filter).unwrap().unwrap();
    assert!(culling.iter().all(|v| v.version.manual_download && v.file.url.is_none()));

    let search = Search {
        query: "sodium".to_owned(),
        kind: Kind::Mod,
        loader: Some(Loader::Fabric),
        game: None,
        offset: 0,
        limit: 5,
    };
    let results = api.search(&search).unwrap();
    assert!(results.hits.iter().any(|h| h.project.key == sodium.key));
    assert!(results.total >= 5);

    // Fabric API 0.169.4+26.4.1's jar.
    let found = api.versions_by_fingerprint(&[3830182043, 1]).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[&3830182043].version.id.as_str(), "10273171");
    assert_eq!(found[&3830182043].project, cf("306612"));
}

/// Fabulously Optimized's files, with `Fabric` tags replaced by `tag`.
fn modpack_files(tag: &str) -> Vec<Version> {
    let files = fixture!("fabulously-optimized-files").replace("\"Fabric\"", tag);
    let files: &'static str = Box::leak(files.into_boxed_str());
    let server = Server::routes(&[
        ("/mods/396246", fixture!("fabulously-optimized")),
        ("/mods/396246/files", files),
    ]);
    server.api().versions("396246", &Filter::default()).unwrap().unwrap()
}

#[test]
fn a_modpacks_files_are_its_versions() {
    let versions = modpack_files("\"Fabric\"");
    assert!(versions.iter().all(|v| v.kind == Kind::Modpack));
    let packs: Vec<PackVersion> = versions.iter().filter_map(Version::pack).collect();
    assert_eq!(packs.len(), 2);
    let pack = &packs[1];
    assert_eq!(pack.id, VersionId::from("9393620"));
    // It has no number until it's read.
    assert_eq!(pack.number, "14.1.2 for 26.2");
    assert_eq!(pack.channel, Channel::Release);
    assert_eq!(pack.game_versions, [GameVersionId::from("26.2")]);
    assert_eq!(pack.loaders, [Loader::Fabric]);
    assert!(!pack.manual_download);
    assert_eq!(pack.contents, None);
    assert_eq!(packs[0].channel, Channel::Beta);

    // One for no loader is vanilla.
    let vanilla = modpack_files("\"Client\"");
    let packs: Vec<PackVersion> = vanilla.iter().filter_map(Version::pack).collect();
    assert_eq!(packs.len(), 2);
    assert!(packs[0].loaders.is_empty());
    // One for loaders the launcher doesn't know can't be installed.
    for tag in ["\"Forge\"", "\"Quilt\""] {
        assert!(modpack_files(tag).iter().all(|v| v.pack().is_none()), "{tag}");
    }
}

#[test]
fn other_projects_files_arent_packs() {
    let server = Server::routes(&[
        ("/mods/453763", fixture!("fresh-animations")),
        ("/mods/453763/files", fixture!("fresh-animations-files")),
    ]);
    let versions = server.api().versions("453763", &Filter::default()).unwrap().unwrap();
    assert_eq!(versions[0].kind, Kind::ResourcePack);
    assert_eq!(versions[0].pack(), None);
}
