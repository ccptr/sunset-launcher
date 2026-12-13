// SPDX-License-Identifier: GPL-2.0-or-later
//! Against a local server that answers each request with the next of a list of
//! scripted responses, and closes the connection after each.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use sunset_net::*;
use sunset_types::{FileHash, Sha1Hash};

#[derive(Clone)]
enum Answer {
    Full(u16, &'static str, Vec<u8>),
    /// Says it sends this much, and closes the connection after the bytes.
    Cut(usize, Vec<u8>),
    /// The same, but goes silent instead.
    Stall(usize, Vec<u8>),
    Chunked(Vec<u8>),
    /// A byte at a time, 20 ms apart.
    Drip(Vec<u8>),
    /// A 404 after a while.
    Late(Duration),
}
use Answer::*;

fn ok(body: &[u8]) -> Answer {
    Full(200, "", body.to_vec())
}

fn status(code: u16) -> Answer {
    Full(code, "", Vec::new())
}

#[derive(Default)]
struct State {
    /// By path. The last answer is repeated.
    answers: HashMap<String, VecDeque<Answer>>,
    requests: Vec<String>,
    active: usize,
    most_active: usize,
    delay: Duration,
}

struct Server {
    base: String,
    state: Arc<Mutex<State>>,
}

impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let state = shared.clone();
                std::thread::spawn(move || serve(stream.unwrap(), &state));
            }
        });
        Self { base, state }
    }

    fn answer(&self, path: &str, answers: &[Answer]) -> String {
        let answers = answers.iter().cloned().collect();
        self.state.lock().unwrap().answers.insert(path.to_owned(), answers);
        self.url(path)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Each request whole, headers and body.
    fn requests(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }

    fn count(&self, path: &str) -> usize {
        let start = format!(" {path} HTTP");
        self.requests().iter().filter(|r| r.contains(&start)).count()
    }
}

fn serve(mut stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = String::new();
    while reader.read_line(&mut request).unwrap_or(0) > 2 {}
    let length = request.to_lowercase().lines().find_map(|line| {
        line.strip_prefix("content-length: ").map(|n| n.trim().parse::<usize>().unwrap())
    });
    let mut body = vec![0; length.unwrap_or(0)];
    reader.read_exact(&mut body).unwrap();
    request.push_str(&String::from_utf8(body).unwrap());
    let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
    let (answer, delay) = {
        let mut state = state.lock().unwrap();
        state.requests.push(request);
        state.active += 1;
        state.most_active = state.most_active.max(state.active);
        let answer = match state.answers.get_mut(&path) {
            Some(list) if list.len() > 1 => list.pop_front().unwrap(),
            Some(list) => list[0].clone(),
            None => status(404),
        };
        (answer, state.delay)
    };
    std::thread::sleep(delay);
    state.lock().unwrap().active -= 1;
    let head = |code: u16, extra: &str, length: usize| {
        format!("HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}\r\n{extra}\r\n")
    };
    let bytes = match &answer {
        Late(time) => {
            std::thread::sleep(*time);
            head(404, "", 0).into_bytes()
        }
        Full(code, extra, body) => [head(*code, extra, body.len()).as_bytes(), body].concat(),
        Cut(length, body) | Stall(length, body) => {
            [head(200, "", *length).as_bytes(), body].concat()
        }
        Drip(body) => head(200, "", body.len()).into_bytes(),
        Chunked(body) => [
            b"HTTP/1.1 200 X\r\nconnection: close\r\ntransfer-encoding: chunked\r\n\r\n".to_vec(),
            format!("{:x}\r\n", body.len()).into_bytes(),
            body.clone(),
            b"\r\n0\r\n\r\n".to_vec(),
        ]
        .concat(),
    };
    let _ = stream.write_all(&bytes);
    match answer {
        Stall(..) => std::thread::sleep(Duration::from_secs(20)),
        Drip(body) => {
            for byte in body {
                std::thread::sleep(Duration::from_millis(20));
                if stream.write_all(&[byte]).is_err() {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn config() -> Config {
    Config {
        https_only: false,
        retry_delay: Duration::from_millis(5),
        max_wait: Duration::from_secs(2),
        stall_timeout: Duration::from_secs(2),
        ..Config::default()
    }
}

fn client() -> Client {
    Client::new(config())
}

/// Waits a minute if asked to. A test of what isn't waited for allows
/// [`SOON`], so that a busy machine can't be mistaken for that wait.
fn patient() -> Client {
    Client::new(Config { max_wait: Duration::from_secs(60), ..config() })
}

const SOON: Duration = Duration::from_secs(15);

/// A folder of its own, removed afterwards.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-net-{}-{count}", std::process::id());
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Every file in it, without those in folders.
    fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sha512(bytes: &[u8]) -> FileHash {
    FileHash::from_bytes(Sha512::digest(bytes).into())
}

fn download(urls: &[&str], to: PathBuf, content: &[u8]) -> Download {
    Download {
        urls: urls.iter().map(|u| u.to_string()).collect(),
        to,
        checksum: Some(Checksum::Sha512(sha512(content))),
        size: Some(content.len() as u64),
    }
}

fn run(downloads: &[Download]) -> Result<Vec<Downloaded>, BatchError> {
    download_all(&client(), downloads, &Cancel::new(), |_| {})
}

/// The one download's error.
fn fails(download: Download) -> Error {
    run(&[download]).unwrap_err().error
}

// JSON requests

#[test]
fn reads_json() {
    let server = Server::new();
    let url = server.answer("/a", &[ok(b"[1, 2]")]);
    assert_eq!(client().get::<Vec<u32>>(&url).unwrap(), [1, 2]);
}

#[test]
fn reads_text() {
    let server = Server::new();
    let url = server.answer("/a", &[status(503), ok(b"a \xff\n")]);
    assert_eq!(client().text(&url).unwrap(), "a \u{fffd}\n");
    let url = server.answer("/b", &[ok(&[b'a'; 65 << 10])]);
    let error = client().text(&url).unwrap_err();
    assert!(matches!(error, Error::TooLarge { limit: 65536, .. }), "{error}");
    let error = client().text(&server.url("/c")).unwrap_err();
    assert!(error.is_not_found());
}

#[test]
fn says_who_it_is() {
    let server = Server::new();
    let url = server.answer("/a", &[ok(b"1")]);
    client().get::<u32>(&url).unwrap();
    let agent = format!("user-agent: {USER_AGENT}\r\n");
    assert!(server.requests()[0].to_lowercase().contains(&agent), "{:?}", server.requests());
    assert!(USER_AGENT.starts_with("sunset-launcher/0.") && !USER_AGENT.contains('@'));
}

#[test]
fn posts_json() {
    let server = Server::new();
    let url = server.answer("/a", &[status(502), ok(b"true")]);
    assert!(client().post::<Value, bool>(&url, &json!({"x": [1]})).unwrap());
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert!(request.starts_with("POST /a "));
        assert!(request.to_lowercase().contains("content-type: application/json"), "{request}");
        assert!(request.ends_with("\r\n\r\n{\"x\":[1]}"), "{request}");
    }
}

#[test]
fn sends_its_own_headers_but_never_says_them() {
    let server = Server::new();
    let url = server.answer("/a", &[status(502), ok(b"1")]);
    let key = [("x-api-key", "$2a$10$secret")];
    assert_eq!(client().get_with::<u32>(&url, &key).unwrap(), 1);
    let posted = server.answer("/b", &[ok(b"true")]);
    assert!(client().post_with::<Value, bool>(&posted, &json!([]), &key).unwrap());
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert!(request.contains("x-api-key: $2a$10$secret\r\n"), "{request}");
    }

    let refused = server.answer("/c", &[Full(403, "", b"{\"errorMessage\": \"no\"}".to_vec())]);
    let error = client().get_with::<u32>(&refused, &key).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("secret"), "{error:?}");
}

#[test]
fn tries_again_when_the_server_has_trouble() {
    for code in [408, 429, 500, 502, 503, 504] {
        let server = Server::new();
        let url = server.answer("/a", &[status(code), status(code), status(code), ok(b"1")]);
        assert_eq!(client().get::<u32>(&url).unwrap(), 1, "{code}");
    }
}

#[test]
fn gives_up_after_four_tries() {
    let server = Server::new();
    let url = server.answer("/a", &[status(503)]);
    let error = client().get::<u32>(&url).unwrap_err();
    assert!(matches!(error, Error::Status { code: 503, .. }), "{error}");
    assert!(error.is_transient());
    assert_eq!(server.count("/a"), 4);
}

#[test]
fn a_refusal_is_final() {
    for code in [400, 401, 403, 404, 410, 501] {
        let server = Server::new();
        let url = server.answer("/a", &[status(code)]);
        let error = client().get::<u32>(&url).unwrap_err();
        assert_eq!(server.count("/a"), 1, "{code}");
        assert_eq!(error.is_not_found(), code == 404);
    }
}

#[test]
fn waits_longer_each_time() {
    let server = Server::new();
    let url = server.answer("/a", &[status(500)]);
    let client = Client::new(Config { retry_delay: Duration::from_millis(100), ..config() });
    let start = Instant::now();
    client.get::<u32>(&url).unwrap_err();
    // 100 + 200 + 400.
    assert!(start.elapsed() >= Duration::from_millis(700));
    assert_eq!(server.count("/a"), 4);
}

#[test]
fn waits_as_long_as_the_server_asks() {
    for header in ["retry-after: 1\r\n", "x-ratelimit-reset: 1\r\n"] {
        let server = Server::new();
        let url = server.answer("/a", &[Full(429, header, vec![]), ok(b"1")]);
        let start = Instant::now();
        assert_eq!(client().get::<u32>(&url).unwrap(), 1);
        assert!(start.elapsed() >= Duration::from_secs(1), "{header}");
    }
}

#[test]
fn a_rate_limit_header_only_counts_when_limited() {
    let server = Server::new();
    let url = server.answer("/a", &[Full(500, "x-ratelimit-reset: 60\r\n", vec![]), ok(b"1")]);
    let start = Instant::now();
    patient().get::<u32>(&url).unwrap();
    assert!(start.elapsed() < SOON);
}

#[test]
fn does_not_wait_for_hours() {
    let server = Server::new();
    let url = server.answer("/a", &[Full(429, "retry-after: 3600\r\n", vec![]), ok(b"1")]);
    let error = client().get::<u32>(&url).unwrap_err();
    assert!(matches!(error, Error::Status { code: 429, .. }));
    assert_eq!(server.count("/a"), 1);
}

#[test]
fn cut_off_json_is_tried_again() {
    let server = Server::new();
    let url = server.answer("/a", &[Cut(10, b"[1".to_vec()), ok(b"[1, 2, 3]")]);
    assert_eq!(client().get::<Vec<u32>>(&url).unwrap().len(), 3);
}

#[test]
fn stalled_json_is_tried_again() {
    let server = Server::new();
    let url = server.answer("/a", &[Stall(10, b"[1".to_vec()), ok(b"[1]")]);
    assert_eq!(client().get::<Vec<u32>>(&url).unwrap(), [1]);
}

#[test]
fn wrong_json_is_final() {
    let server = Server::new();
    let url = server.answer("/a", &[ok(b"{}")]);
    assert!(matches!(client().get::<u32>(&url).unwrap_err(), Error::Json { .. }));
    assert_eq!(server.count("/a"), 1);
}

#[test]
fn a_huge_answer_is_not_read() {
    let server = Server::new();
    let url = server.answer("/a", &[Chunked(vec![b' '; (64 << 20) + 1])]);
    let error = client().get::<u32>(&url).unwrap_err();
    assert!(matches!(error, Error::TooLarge { .. }), "{error}");
    assert_eq!(server.count("/a"), 1);
}

#[test]
fn says_what_the_server_said() {
    let message = |body: &str| {
        let server = Server::new();
        let url = server.answer("/a", &[Full(400, "", body.as_bytes().to_vec())]);
        match client().get::<u32>(&url).unwrap_err() {
            Error::Status { message, .. } => message,
            e => panic!("{e}"),
        }
    };
    assert_eq!(message(r#"{"error":"request_error","description":"bad ids"}"#), "bad ids");
    assert_eq!(message("plain"), "plain");
    assert_eq!(message("<!doctype html><p>no"), "");
    // Nothing that could drive a terminal.
    assert_eq!(message("a\u{1b}[31mb\r\nc"), "a [31mb  c");
    assert_eq!(message(&"x".repeat(5000)).len(), 200);
}

#[test]
fn nobody_listening() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    drop(listener);
    let error = client().get::<u32>(&url).unwrap_err();
    assert!(error.is_transient() && !error.is_offline(), "{error}");
}

#[test]
fn no_such_host_is_offline_and_not_tried_again() {
    let client = Client::new(Config { retry_delay: Duration::from_secs(60), ..config() });
    // Too long for a name, so no DNS server is asked: one could take its time.
    let host = format!("{}.invalid", "a".repeat(64));
    let start = Instant::now();
    let error = client.get::<u32>(&format!("http://{host}/")).unwrap_err();
    assert!(error.is_offline(), "{error:?}");
    assert!(start.elapsed() < SOON);
}

#[test]
fn only_https_unless_told_otherwise() {
    let server = Server::new();
    let url = server.answer("/a", &[ok(b"1")]);
    Client::default().get::<u32>(&url).unwrap_err();
    assert!(server.requests().is_empty());
}

#[test]
fn encodes() {
    assert_eq!(encode("a-b_c.d~9").to_string(), "a-b_c.d~9");
    assert_eq!(
        encode(r#"["1.14 é&/?#%"]"#).to_string(),
        "%5B%221.14%20%C3%A9%26%2F%3F%23%25%22%5D"
    );
}

// Downloads

#[test]
fn downloads_a_file() {
    let (server, dir) = (Server::new(), Dir::new());
    let content = vec![7; 300_000];
    let url = server.answer("/f", &[ok(&content)]);
    let to = dir.file("deep/er/f.jar");
    let done = run(&[download(&[&url], to.clone(), &content)]).unwrap();
    assert_eq!(done, [Downloaded { hash: sha512(&content), size: 300_000 }]);
    assert_eq!(fs::read(&to).unwrap(), content);
    assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 1, "no leftovers");
    assert!(server.requests()[0].to_lowercase().contains("accept-encoding: identity\r\n"));
}

#[test]
fn nothing_to_download() {
    assert_eq!(run(&[]).unwrap(), []);
}

#[test]
fn results_are_in_order() {
    let (server, dir) = (Server::new(), Dir::new());
    let contents: Vec<Vec<u8>> = (0..40).map(|i| vec![i; i as usize * 100]).collect();
    let downloads: Vec<Download> = (contents.iter().enumerate())
        .map(|(i, content)| {
            let url = server.answer(&format!("/{i}"), &[ok(content)]);
            download(&[&url], dir.file(&i.to_string()), content)
        })
        .collect();
    let hashes: Vec<FileHash> = run(&downloads).unwrap().iter().map(|d| d.hash).collect();
    assert_eq!(hashes, contents.iter().map(|c| sha512(c)).collect::<Vec<_>>());
    assert_eq!(dir.names().len(), 40);
}

#[test]
fn several_at_once_but_not_all() {
    let (server, dir) = (Server::new(), Dir::new());
    server.state.lock().unwrap().delay = Duration::from_millis(500);
    let url = server.answer("/f", &[ok(b"x")]);
    let downloads: Vec<Download> =
        (0..20).map(|i| download(&[&url], dir.file(&i.to_string()), b"x")).collect();
    run(&downloads).unwrap();
    assert_eq!(server.state.lock().unwrap().most_active, 8);
}

#[test]
fn replaces_what_is_there() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    fs::write(dir.file("f"), "old").unwrap();
    run(&[download(&[&url], dir.file("f"), b"new")]).unwrap();
    assert_eq!(fs::read(dir.file("f")).unwrap(), b"new");
}

#[test]
fn a_failure_leaves_what_is_there() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"bad")]);
    fs::write(dir.file("f"), "old").unwrap();
    let error = fails(download(&[&url], dir.file("f"), b"new"));
    assert!(matches!(error, Error::Checksum { .. }), "{error}");
    assert_eq!(fs::read(dir.file("f")).unwrap(), b"old");
    assert_eq!(dir.names(), ["f"], "no leftovers");
}

#[test]
fn a_damaged_file_is_tried_again() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"bad"), ok(b"new")]);
    run(&[download(&[&url], dir.file("f"), b"new")]).unwrap();
    assert_eq!(dir.names(), ["f"]);
}

#[test]
fn checks_sha1() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    let with = |content: &[u8]| Download {
        checksum: Some(Checksum::Sha1(Sha1Hash::from_bytes(Sha1::digest(content).into()))),
        ..download(&[&url], dir.file("f"), b"new")
    };
    assert_eq!(run(&[with(b"new")]).unwrap()[0].hash, sha512(b"new"));
    assert!(matches!(fails(with(b"other")), Error::Checksum { .. }));
}

#[test]
fn without_a_checksum_the_hash_is_still_known() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[Chunked(b"new".to_vec())]);
    let unknown =
        Download { checksum: None, size: None, ..download(&[&url], dir.file("f"), b"new") };
    assert_eq!(run(&[unknown]).unwrap(), [Downloaded { hash: sha512(b"new"), size: 3 }]);
}

#[test]
fn what_is_there_already() {
    let dir = Dir::new();
    let path = dir.file("f");
    let file = download(&[], path.clone(), b"new");
    let there = |content: &[u8], file: &Download| {
        fs::write(&path, content).unwrap();
        (file.is_there(), file.is_intact())
    };
    assert_eq!((file.is_there(), file.is_intact()), (false, false));
    assert_eq!(there(b"new", &file), (true, true));
    assert_eq!(there(b"old", &file), (true, false));
    assert_eq!(there(b"newer", &file), (false, false));
    let sha1 = Checksum::Sha1(Sha1Hash::from_bytes(Sha1::digest(b"new").into()));
    let file = Download { checksum: Some(sha1), size: None, ..file };
    assert_eq!(there(b"new", &file), (true, true));
    assert_eq!(there(b"newer", &file), (true, false));
    let file = Download { checksum: None, ..file };
    assert_eq!(there(b"newer", &file), (true, true));
    let folder = Download { to: dir.0.clone(), ..file };
    assert_eq!((folder.is_there(), folder.is_intact()), (false, false));
}

#[test]
fn a_cut_off_file_never_appears() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[Cut(10, b"new".to_vec())]);
    // Even when there's nothing to check it against.
    let unknown =
        Download { checksum: None, size: None, ..download(&[&url], dir.file("f"), b"new") };
    let error = fails(unknown);
    assert!(error.is_transient(), "{error}");
    assert_eq!(server.count("/f"), 4);
    assert!(dir.names().is_empty());
}

#[test]
fn a_stalled_file_is_tried_again() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[Stall(3, b"n".to_vec()), ok(b"new")]);
    run(&[download(&[&url], dir.file("f"), b"new")]).unwrap();
    assert_eq!(server.count("/f"), 2);
    assert_eq!(dir.names(), ["f"]);
}

#[test]
fn a_file_of_the_wrong_size() {
    let (server, dir) = (Server::new(), Dir::new());
    for sent in ["ne", "newer"] {
        let url = server.answer("/f", &[ok(sent.as_bytes())]);
        let wrong = Download { checksum: None, ..download(&[&url], dir.file("f"), b"new") };
        let error = fails(wrong);
        assert!(matches!(error, Error::Size { expected: 3, .. }), "{error}");
    }
    assert!(dir.names().is_empty());
}

#[test]
fn a_file_that_is_too_long_is_not_read_to_the_end() {
    let (server, dir) = (Server::new(), Dir::new());
    // Waiting for the rest would be a timeout instead.
    let url = server.answer("/f", &[Stall(1000, b"newer".to_vec())]);
    let error = fails(download(&[&url], dir.file("f"), b"new"));
    assert!(matches!(error, Error::Size { expected: 3, got: 5, .. }), "{error}");
}

#[test]
fn a_file_waits_as_long_as_the_server_asks() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[Full(429, "retry-after: 1\r\n", vec![]), ok(b"new")]);
    let start = Instant::now();
    run(&[download(&[&url], dir.file("f"), b"new")]).unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
}

#[test]
fn a_missing_file_is_final() {
    let (server, dir) = (Server::new(), Dir::new());
    assert!(fails(download(&[&server.url("/gone")], dir.file("f"), b"x")).is_not_found());
    assert_eq!(server.count("/gone"), 1);
}

#[test]
fn other_places_are_tried() {
    let (server, dir) = (Server::new(), Dir::new());
    let gone = server.url("/gone");
    let broken = server.answer("/broken", &[status(503)]);
    let good = server.answer("/good", &[status(503), ok(b"new")]);
    // Back to the ones that may still work, but not to the one that won't.
    run(&[download(&[&gone, &broken, &good], dir.file("f"), b"new")]).unwrap();
    assert_eq!(server.count("/gone"), 1);
    assert_eq!(server.count("/broken"), 2);
    assert_eq!(server.count("/good"), 2);
}

#[test]
fn every_place_gets_a_try() {
    let (server, dir) = (Server::new(), Dir::new());
    let bad: Vec<String> =
        (0..6).map(|i| server.answer(&format!("/{i}"), &[status(503)])).collect();
    let good = server.answer("/good", &[ok(b"new")]);
    let urls: Vec<&str> = bad.iter().chain([&good]).map(String::as_str).collect();
    run(&[download(&urls, dir.file("f"), b"new")]).unwrap();
}

#[test]
fn another_place_does_not_wait_for_the_first() {
    let (server, dir) = (Server::new(), Dir::new());
    let busy = server.answer("/busy", &[Full(429, "retry-after: 60\r\n", vec![])]);
    let good = server.answer("/good", &[ok(b"new")]);
    let start = Instant::now();
    let downloads = [download(&[&busy, &good], dir.file("f"), b"new")];
    download_all(&patient(), &downloads, &Cancel::new(), |_| {}).unwrap();
    assert!(start.elapsed() < SOON);
}

#[test]
fn nowhere_to_get_it() {
    let dir = Dir::new();
    assert!(matches!(fails(download(&[], dir.file("f"), b"x")), Error::NoUrl { .. }));
}

#[test]
fn a_place_it_cannot_write_to() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    fs::write(dir.file("f"), "").unwrap();
    let other = server.answer("/other", &[ok(b"new")]);
    let error = fails(download(&[&url, &other], dir.file("f/g"), b"new"));
    assert!(matches!(error, Error::File { .. }), "{error}");
    assert_eq!(server.requests().len(), 1, "trying again won't help");
}

#[test]
fn a_folder_in_the_way() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    fs::create_dir_all(dir.file("f/full")).unwrap();
    let error = fails(download(&[&url], dir.file("f"), b"new"));
    assert!(matches!(error, Error::File { .. }), "{error}");
    assert_eq!(dir.names(), ["f"], "no leftovers");
}

#[test]
fn one_failure_stops_the_rest() {
    let (server, dir) = (Server::new(), Dir::new());
    let slow = server.answer("/slow", &[Stall(3, b"n".to_vec())]);
    let mut downloads = vec![download(&[&server.url("/gone")], dir.file("gone"), b"new")];
    downloads.extend((0..50).map(|i| download(&[&slow], dir.file(&i.to_string()), b"new")));
    let client = Client::new(Config { retry_delay: Duration::from_secs(60), ..config() });
    let start = Instant::now();
    let failed = download_all(&client, &downloads, &Cancel::new(), |_| {}).unwrap_err();
    assert_eq!(failed.index, Some(0));
    assert!(failed.error.is_not_found());
    assert!(server.count("/slow") < 20, "{}", server.count("/slow"));
    assert!(start.elapsed() < SOON);
    assert!(dir.names().is_empty());
}

#[test]
fn the_first_failure_is_the_one_reported() {
    let (server, dir) = (Server::new(), Dir::new());
    let late = server.answer("/late", &[Late(Duration::from_secs(1))]);
    let downloads = [
        download(&[&late], dir.file("late"), b"new"),
        download(&[&server.url("/gone")], dir.file("gone"), b"new"),
    ];
    assert_eq!(run(&downloads).unwrap_err().index, Some(1));
}

#[test]
fn what_had_finished_stays() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    let late = server.answer("/late", &[status(503), status(503), status(404)]);
    let client = Client::new(Config { retry_delay: Duration::from_secs(1), ..config() });
    let downloads =
        [download(&[&url], dir.file("f"), b"new"), download(&[&late], dir.file("late"), b"new")];
    let failed = download_all(&client, &downloads, &Cancel::new(), |_| {}).unwrap_err();
    assert_eq!(failed.index, Some(1));
    assert_eq!(dir.names(), ["f"]);
}

#[test]
fn reports_progress() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"bad"), ok(b"new")]);
    let mut events = Vec::new();
    let downloads = [download(&[&url], dir.file("f"), b"new")];
    download_all(&client(), &downloads, &Cancel::new(), |e| events.push(e)).unwrap();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], Event::Started { index: 0 });
    assert!(
        matches!(&events[1], Event::Retrying { index: 0, error } if error.contains("checksum"))
    );
    assert_eq!(events[2], Event::Finished { index: 0 });
}

#[test]
fn cancelling_stops_everything() {
    let (server, dir) = (Server::new(), Dir::new());
    let slow = server.answer("/slow", &[status(503)]);
    let client = Client::new(Config { retry_delay: Duration::from_secs(60), ..config() });
    let downloads: Vec<Download> =
        (0..20).map(|i| download(&[&slow], dir.file(&i.to_string()), b"new")).collect();
    let cancel = Cancel::new();
    let other = cancel.clone();
    let start = Instant::now();
    let failed = download_all(&client, &downloads, &cancel, |e| {
        if let Event::Retrying { .. } = e {
            other.cancel();
        }
    })
    .unwrap_err();
    assert!(matches!(failed, BatchError { index: None, error: Error::Cancelled }), "{failed:?}");
    assert!(start.elapsed() < SOON);
    assert!(dir.names().is_empty());
}

#[test]
fn cancelling_stops_a_file_that_is_still_coming() {
    let (server, dir) = (Server::new(), Dir::new());
    let body = vec![7; 500];
    let url = server.answer("/f", &[Drip(body.clone())]);
    let downloads = [download(&[&url], dir.file("f"), &body)];
    let cancel = Cancel::new();
    let other = cancel.clone();
    let failed = download_all(&client(), &downloads, &cancel, |e| {
        if let Event::Progress { index: 0, received } = e {
            assert!((1..500).contains(&received), "{received}");
            other.cancel();
        }
    })
    .unwrap_err();
    assert!(matches!(failed, BatchError { index: None, error: Error::Cancelled }), "{failed:?}");
    assert!(dir.names().is_empty());
}

#[test]
fn cancelled_before_it_started() {
    let (server, dir) = (Server::new(), Dir::new());
    let url = server.answer("/f", &[ok(b"new")]);
    let cancel = Cancel::new();
    cancel.cancel();
    let downloads = [download(&[&url], dir.file("f"), b"new")];
    let failed = download_all(&client(), &downloads, &cancel, |_| {}).unwrap_err();
    assert!(matches!(failed.error, Error::Cancelled));
    assert!(server.requests().is_empty());
}

#[test]
fn a_failed_batch_does_not_cancel_the_callers_other_work() {
    let (server, dir) = (Server::new(), Dir::new());
    let cancel = Cancel::new();
    let downloads = [download(&[&server.url("/gone")], dir.file("f"), b"x")];
    download_all(&client(), &downloads, &cancel, |_| {}).unwrap_err();
    assert!(!cancel.is_cancelled());
}
