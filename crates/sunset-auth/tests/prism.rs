// SPDX-License-Identifier: GPL-2.0-or-later
//! Made-up Prism account files and made-up answers from Mojang, given by a local
//! server. No test reads a real `accounts.json`.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf, absolute};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use sunset_auth::*;
use sunset_net::{Cancel, Client, Config};

const STEVE: &str = "ec561538f3fd461daff5086b22154bce";
const ALEX: &str = "6ab4317889fd490597f60f67d9d76fd9";
const TOKEN: &str = "made-up-access-token";
const REFRESH: &str = "made-up-refresh-token";

/// A folder of its own, removed afterwards.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-auth-{}-{count}", std::process::id());
        let path = absolute(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)).unwrap();
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("prism")).unwrap();
        Self(path)
    }

    fn prism(&self) -> PathBuf {
        self.0.join("prism")
    }

    fn accounts_path(&self) -> PathBuf {
        self.0.join("data/accounts.toml")
    }

    fn accounts(&self) -> Accounts {
        Accounts::load(&self.accounts_path()).unwrap()
    }

    /// Writes Prism's file, as Prism 11.1.1 does.
    fn write_prism(&self, accounts: &[Value]) {
        let file = json!({ "accounts": accounts, "formatVersion": 3 });
        let text = serde_json::to_string_pretty(&file).unwrap();
        fs::write(self.prism().join("accounts.json"), text).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A Microsoft account as Prism keeps it, with every token made up.
fn microsoft(id: &str, name: &str, token: &str, expires: i64) -> Value {
    json!({
        "active": true,
        "entitlement": { "canPlayMinecraft": true, "ownsMinecraft": true },
        "msa": {
            "exp": expires, "iat": expires - 86_400,
            "refresh_token": REFRESH, "token": "made-up-msa-token",
        },
        "msa-client-id": "00000000-0000-0000-0000-000000000000",
        "profile": {
            "capes": [], "id": id, "name": name,
            "skin": { "id": "", "url": "", "variant": "" },
        },
        "type": "MSA",
        "utoken": { "exp": expires, "extra": { "uhs": "1234" }, "iat": expires - 86_400, "token": "made-up" },
        "xrp-mc": { "exp": expires, "iat": expires - 86_400, "token": "made-up" },
        "ygg": { "exp": expires, "iat": expires - 86_400, "token": token },
    })
}

fn offline(id: &str, name: &str) -> Value {
    json!({
        "entitlement": { "canPlayMinecraft": true, "ownsMinecraft": true },
        "profile": { "capes": [], "id": id, "name": name, "skin": { "id": "", "url": "", "variant": "" } },
        "type": "Offline",
        "ygg": { "iat": 1_800_000_000, "token": "0" },
    })
}

fn tomorrow() -> i64 {
    Timestamp::now().as_second() + 86_400
}

fn yesterday() -> i64 {
    Timestamp::now().as_second() - 86_400
}

type Answers = HashMap<&'static str, (u16, String)>;

/// Answers by path, and remembers each request's path and authorization.
struct Server {
    base: String,
    answers: Arc<Mutex<Answers>>,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl Server {
    /// Mojang's answers for an owner of the game named `name`.
    fn owner(id: &str, name: &str) -> Self {
        let server = Self::new();
        server.answer("/minecraft/profile", 200, json!({ "id": id, "name": name, "skins": [] }));
        let items = json!([
            { "name": "product_minecraft", "signature": "made-up" },
            { "name": "game_minecraft", "signature": "made-up" },
        ]);
        let entitlements = json!({ "items": items, "signature": "made-up", "keyId": "1" });
        server.answer("/entitlements/license", 200, entitlements);
        server
    }

    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answers = Arc::new(Mutex::new(Answers::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (given, seen) = (answers.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                answer(stream.unwrap(), &given, &seen);
            }
        });
        Self { base, answers, requests }
    }

    fn answer(&self, path: &'static str, code: u16, body: Value) {
        self.answers.lock().unwrap().insert(path, (code, body.to_string()));
    }

    fn services(&self) -> Services {
        Services::with_base(client(), &self.base)
    }

    fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

fn client() -> Client {
    Client::new(Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() })
}

/// Services that can't be reached.
fn unreachable() -> Services {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    Services::with_base(client(), &base)
}

fn answer(mut stream: TcpStream, answers: &Mutex<Answers>, seen: &Mutex<Vec<(String, String)>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = String::new();
    while reader.read_line(&mut head).unwrap() > 2 {}
    let target = head.split(' ').nth(1).unwrap().to_owned();
    let authorization = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization").then(|| value.trim().to_owned())
    });
    seen.lock().unwrap().push((target.clone(), authorization.unwrap_or_default()));
    let path = target.split('?').next().unwrap();
    let (code, body) = answers.lock().unwrap().get(path).cloned().unwrap_or((404, String::new()));
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
    )
    .unwrap();
}

#[test]
fn reads_prisms_accounts() {
    let dir = Dir::new();
    let mut nameless = microsoft(ALEX, "Alex", TOKEN, 1_800_000_000);
    nameless["profile"] = json!({});
    let mut unknown = microsoft(ALEX, "Alex", TOKEN, 1_800_000_000);
    unknown["type"] = json!("Mojang");
    dir.write_prism(&[
        microsoft(&STEVE.to_uppercase(), "Steve", TOKEN, 1_800_000_000),
        offline(ALEX, "Alex"),
        nameless,
        unknown,
    ]);
    let accounts = read_prism(&dir.prism()).unwrap();
    let token = PrismToken {
        token: Token::new(TOKEN.to_owned()),
        expires: Some(Timestamp::from_second(1_800_000_000).unwrap()),
    };
    let steve = PrismAccount {
        kind: PrismKind::Microsoft,
        id: STEVE.to_owned(),
        name: "Steve".to_owned(),
        token: Some(token),
    };
    assert_eq!(accounts[0], steve);
    assert_eq!((accounts[1].kind, accounts[1].name.as_str()), (PrismKind::Offline, "Alex"));
    assert_eq!(accounts.len(), 2);
    let shown = format!("{accounts:?}");
    assert!(!shown.contains(TOKEN) && !shown.contains(REFRESH), "{shown}");
}

#[test]
fn only_prisms_format_3_is_read() {
    let dir = Dir::new();
    let path = dir.prism().join("accounts.json");
    for (text, found) in
        [(r#"{"formatVersion": 4, "accounts": []}"#, "4"), (r#"{"accounts": []}"#, "none")]
    {
        fs::write(&path, text).unwrap();
        let error = read_prism(&dir.prism()).unwrap_err();
        assert!(matches!(&error, AuthError::PrismFormat { found: f, .. } if f == found), "{error}");
        let message = error.to_string();
        assert!(
            message.contains(&format!("format {found}")) && message.contains("format 3"),
            "{message}"
        );
    }
}

#[test]
fn adds_an_account_that_owns_the_game() {
    let dir = Dir::new();
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, tomorrow())]);
    // Renamed since Prism last asked.
    let server = Server::owner(STEVE, "Steven");
    let mut accounts = dir.accounts();
    let account = accounts.add_prism(&server.services(), &dir.prism(), STEVE).unwrap().clone();
    assert_eq!((account.id.as_str(), account.name.as_str()), (STEVE, "Steven"));
    assert_eq!(account.prism.as_deref(), Some(dir.prism().as_path()));
    assert!(account.owns_game.is_some());
    assert_eq!(accounts.default(), Some(&account));

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].0, "/minecraft/profile");
    assert!(requests[1].0.starts_with("/entitlements/license?requestId="));
    assert!(requests.iter().all(|(_, authorization)| *authorization == format!("Bearer {TOKEN}")));

    // What is kept has no token in it, and is read back the same.
    let text = fs::read_to_string(dir.accounts_path()).unwrap();
    assert!(!text.contains(TOKEN) && !text.contains(REFRESH), "{text}");
    assert_eq!(dir.accounts().list(), [account]);
}

#[test]
fn refuses_accounts_that_cant_play() {
    let dir = Dir::new();
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, tomorrow()), offline(ALEX, "Alex")]);
    let server = Server::owner(STEVE, "Steve");
    let mut accounts = dir.accounts();
    let mut add =
        |id| accounts.add_prism(&server.services(), &dir.prism(), id).map(|_| ()).unwrap_err();

    assert!(matches!(add(ALEX), AuthError::PrismOffline { .. }));
    assert!(matches!(add("00000000000000000000000000000000"), AuthError::NoAccount { .. }));
    server.answer("/entitlements/license", 200, json!({ "items": [] }));
    assert!(matches!(add(STEVE), AuthError::NotOwned { .. }));
    server.answer("/minecraft/profile", 404, json!({ "error": "NOT_FOUND" }));
    assert!(matches!(add(STEVE), AuthError::NoProfile));
    server.answer("/minecraft/profile", 200, json!({ "id": ALEX, "name": "Alex" }));
    assert!(matches!(add(STEVE), AuthError::WrongProfile { other, .. } if other == "Alex"));
    server.answer("/minecraft/profile", 401, json!({}));
    assert!(matches!(add(STEVE), AuthError::Expired { .. }));
    assert!(accounts.list().is_empty());
    assert!(!dir.accounts_path().exists());
}

#[test]
fn logs_in_with_prisms_token() {
    let dir = Dir::new();
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, tomorrow())]);
    let server = Server::owner(STEVE, "Steve");
    let mut accounts = dir.accounts();
    accounts.add_prism(&server.services(), &dir.prism(), STEVE).unwrap();
    let before = accounts.get(STEVE).unwrap().owns_game.unwrap();

    // Prism has renewed it since.
    dir.write_prism(&[microsoft(STEVE, "Steve", "renewed", tomorrow())]);
    server.answer("/minecraft/profile", 200, json!({ "id": STEVE, "name": "Steven" }));
    let login = accounts.login(&server.services(), STEVE).unwrap();
    assert!(login.online);
    let session = &login.session;
    assert_eq!((session.name.as_str(), session.uuid.as_str()), ("Steven", STEVE));
    assert_eq!(session.token, Token::new("renewed".to_owned()));
    let account = accounts.get(STEVE).unwrap();
    assert_eq!(account.name, "Steven");
    assert!(account.owns_game.unwrap() >= before);
    assert_eq!(server.requests().last().unwrap().1, "Bearer renewed");
}

#[test]
fn plays_offline_only_once_found_to_own_the_game() {
    let dir = Dir::new();
    // Without a network, an expired token is no reason not to play offline.
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, yesterday())]);
    let server = Server::owner(STEVE, "Steve");
    let mut accounts = dir.accounts();
    accounts.add_prism(&server.services(), &dir.prism(), STEVE).unwrap();

    let login = accounts.login(&unreachable(), STEVE).unwrap();
    assert!(!login.online);
    assert_eq!(login.session.token, Token::new(TOKEN.to_owned()));

    // Mojang says it doesn't own the game any more.
    server.answer("/entitlements/license", 200, json!({ "items": [] }));
    let error = accounts.login(&server.services(), STEVE).unwrap_err();
    assert!(matches!(error, AuthError::NotOwned { .. }), "{error}");
    assert_eq!(accounts.get(STEVE).unwrap().owns_game, None);
    let error = accounts.login(&unreachable(), STEVE).unwrap_err();
    assert!(matches!(error, AuthError::NeverChecked { .. }), "{error}");
}

#[test]
fn an_account_signed_out_in_prism_cant_be_used() {
    let dir = Dir::new();
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, tomorrow())]);
    let server = Server::owner(STEVE, "Steve");
    let mut accounts = dir.accounts();
    accounts.add_prism(&server.services(), &dir.prism(), STEVE).unwrap();
    dir.write_prism(&[]);
    for services in [server.services(), unreachable()] {
        let error = accounts.login(&services, STEVE).unwrap_err();
        assert!(matches!(error, AuthError::SignedOut { .. }), "{error}");
    }
    let error = accounts.wait_for_prism(STEVE, &Cancel::new()).unwrap_err();
    assert!(matches!(error, AuthError::SignedOut { .. }), "{error}");
}

#[test]
fn waits_for_prism_to_renew_a_refused_token() {
    let dir = Dir::new();
    dir.write_prism(&[microsoft(STEVE, "Steve", TOKEN, tomorrow())]);
    let server = Server::owner(STEVE, "Steve");
    let mut accounts = dir.accounts();
    accounts.add_prism(&server.services(), &dir.prism(), STEVE).unwrap();

    // Signed out elsewhere, though it hasn't expired.
    server.answer("/minecraft/profile", 401, json!({}));
    let error = accounts.login(&server.services(), STEVE).unwrap_err();
    assert!(matches!(error, AuthError::Expired { .. }), "{error}");

    // The same token, or an expired one, isn't waited for.
    let cancel = Cancel::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            dir.write_prism(&[microsoft(STEVE, "Steve", "renewed", yesterday())]);
            std::thread::sleep(Duration::from_millis(300));
            cancel.cancel();
        });
        let error = accounts.wait_for_prism(STEVE, &cancel).unwrap_err();
        assert!(matches!(error, AuthError::Cancelled), "{error}");
    });

    // Prism writes a new file beside it and moves that over it.
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            let renewed = microsoft(STEVE, "Steve", "renewed", tomorrow());
            let text = json!({ "accounts": [renewed], "formatVersion": 3 }).to_string();
            let new = dir.prism().join("accounts.json.new");
            fs::write(&new, text).unwrap();
            fs::write(dir.prism().join("prismlauncher.cfg"), "").unwrap();
            std::thread::sleep(Duration::from_millis(300));
            fs::rename(&new, dir.prism().join("accounts.json")).unwrap();
        });
        accounts.wait_for_prism(STEVE, &Cancel::new()).unwrap();
    });
    server.answer("/minecraft/profile", 200, json!({ "id": STEVE, "name": "Steve" }));
    assert!(accounts.login(&server.services(), STEVE).unwrap().online);
}

#[test]
fn chooses_and_removes_accounts() {
    let dir = Dir::new();
    dir.write_prism(&[
        microsoft(STEVE, "Steve", TOKEN, tomorrow()),
        microsoft(ALEX, "Alex", "other", tomorrow()),
    ]);
    let (steve, alex) = (Server::owner(STEVE, "Steve"), Server::owner(ALEX, "Alex"));
    let mut accounts = dir.accounts();
    accounts.add_prism(&steve.services(), &dir.prism(), STEVE).unwrap();
    accounts.add_prism(&alex.services(), &dir.prism(), ALEX).unwrap();
    // The first one stays the default.
    assert_eq!(accounts.default().unwrap().id, STEVE);
    accounts.set_default(ALEX).unwrap();
    assert_eq!(dir.accounts().default().unwrap().id, ALEX);

    accounts.remove(ALEX).unwrap();
    // The only one left is the default.
    assert_eq!(accounts.default().unwrap().id, STEVE);
    assert!(matches!(accounts.set_default(ALEX), Err(AuthError::NoAccount { .. })));
    let names: Vec<_> = dir.accounts().list().iter().map(|a| a.name.clone()).collect();
    assert_eq!(names, ["Steve"]);
    // Prism's file is never changed.
    assert_eq!(read_prism(&dir.prism()).unwrap().len(), 2);
}

#[test]
fn changes_made_elsewhere_are_kept() {
    let dir = Dir::new();
    dir.write_prism(&[
        microsoft(STEVE, "Steve", TOKEN, tomorrow()),
        microsoft(ALEX, "Alex", "other", tomorrow()),
    ]);
    let mut first = dir.accounts();
    let mut second = dir.accounts();
    first.add_prism(&Server::owner(STEVE, "Steve").services(), &dir.prism(), STEVE).unwrap();
    second.add_prism(&Server::owner(ALEX, "Alex").services(), &dir.prism(), ALEX).unwrap();
    assert_eq!(dir.accounts().list().len(), 2);
}

#[test]
fn a_newer_list_of_accounts_is_left_alone() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("data")).unwrap();
    fs::write(dir.accounts_path(), "format = 2\nsomething = \"new\"\n").unwrap();
    let error = Accounts::load(&dir.accounts_path()).unwrap_err();
    assert!(matches!(error, AuthError::Newer { format: 2, .. }), "{error}");
}
