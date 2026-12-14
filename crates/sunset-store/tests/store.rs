// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::{self, OpenOptions};
use std::io::{Cursor, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha512};
use sunset_store::*;
use sunset_types::{FileHash, Jar, JarMeta, Sha1Hash, Side};
use zip::write::{SimpleFileOptions, ZipWriter};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        fs::write(self.0.join(name), bytes).unwrap();
        self.0.join(name)
    }

    fn store(&self) -> Store {
        Store::open(&self.0).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn hash(bytes: &[u8]) -> FileHash {
    FileHash::from_bytes(Sha512::digest(bytes).into())
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn json(id: &str, rest: &str) -> String {
    format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1.0"{rest}}}"#)
}

fn fabric(id: &str, rest: &str) -> Vec<u8> {
    zip(&[("fabric.mod.json", json(id, rest).as_bytes())])
}

fn bundling(id: &str, inner: &[u8]) -> Vec<u8> {
    let json = json(id, r#","jars":[{"file":"a.jar"}]"#);
    zip(&[("fabric.mod.json", json.as_bytes()), ("a.jar", inner)])
}

fn read(jar: &[u8]) -> Result<Jar, JarError> {
    read_jar(Cursor::new(jar))
}

fn meta(jar: &[u8]) -> JarMeta {
    read(jar).unwrap().meta().unwrap().clone()
}

/// Writes to the file itself, rather than replacing it.
fn overwrite(path: &Path, at: u64, bytes: &[u8]) {
    let mut file = OpenOptions::new().write(true).open(path).unwrap();
    file.seek(SeekFrom::Start(at)).unwrap();
    file.write_all(bytes).unwrap();
}

fn leftovers(dir: &Dir) -> usize {
    fs::read_dir(dir.0.join("store/incoming")).unwrap().count()
}

#[test]
fn import_files_under_their_hash() {
    let dir = Dir::new("import");
    let store = dir.store();
    let file = dir.file("a.jar", b"hello");
    let h = store.import(&file).unwrap();
    assert_eq!(h, hash(b"hello"));
    assert!(store.contains(&h) && file.exists());
    let hex = h.to_hex();
    assert_eq!(store.path(&h), dir.0.join("store/sha512").join(&hex[..2]).join(&hex[2..]));
    assert_eq!(store.import(&file).unwrap(), h);
    assert_eq!(leftovers(&dir), 0);
    assert!(store.import(&dir.0.join("nothing")).is_err());
    assert_eq!(leftovers(&dir), 0);
}

#[test]
fn files_are_found_by_the_sha1_they_were_downloaded_by() {
    let dir = Dir::new("sha1");
    let store = dir.store();
    let sha1: Sha1Hash = "b62ca8ec10d07e6bf5ac8dae0c8c1d2e6a1e3356".parse().unwrap();
    let h = store.import(&dir.file("a.jar", b"hello")).unwrap();
    assert_eq!(store.by_sha1(&sha1), None);
    store.keep_sha1(&sha1, &h);
    assert_eq!(store.by_sha1(&sha1), Some(h));
    // Only while the file is there.
    fs::remove_file(store.path(&h)).unwrap();
    assert_eq!(store.by_sha1(&sha1), None);
    assert_eq!(leftovers(&dir), 0);
}

#[test]
fn import_from_a_reader() {
    let dir = Dir::new("import-from");
    let store = dir.store();
    let h = store.import_from(&b"hello"[..]).unwrap();
    assert_eq!(h, hash(b"hello"));
    assert_eq!(fs::read(store.path(&h)).unwrap(), b"hello");

    struct Failing;
    impl std::io::Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("bad CRC"))
        }
    }
    let error = store.import_from(Failing).unwrap_err();
    assert!(matches!(&error, Error::Read(e) if e.to_string() == "bad CRC"), "{error}");
    assert_eq!(leftovers(&dir), 0);
}

/// Makes it look as if it was last written to a while ago.
fn age(path: &Path, seconds: u64) {
    let time = SystemTime::now() - Duration::from_secs(seconds);
    set_modified(path, time);
}

fn set_modified(path: &Path, time: SystemTime) {
    OpenOptions::new().write(true).open(path).unwrap().set_modified(time).unwrap();
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

#[test]
fn adopting_again() {
    let dir = Dir::new("adopt");
    let store = dir.store();
    let h = hash(b"x");
    for _ in 0..2 {
        let part = store.incoming();
        fs::write(&part, b"x").unwrap();
        store.adopt(&part, &h).unwrap();
        assert!(!part.exists());
        assert_eq!(store.check(&h).unwrap(), Health::Good);
    }
    // A damaged one is replaced.
    overwrite(&store.path(&h), 0, b"y");
    let part = store.incoming();
    fs::write(&part, b"x").unwrap();
    store.adopt(&part, &h).unwrap();
    assert_eq!(fs::read(store.path(&h)).unwrap(), b"x");
}

#[test]
fn placing_replaces_what_is_there() {
    let dir = Dir::new("place");
    let store = dir.store();
    let a = store.import(&dir.file("a", b"aaa")).unwrap();
    let b = store.import(&dir.file("b", b"bbb")).unwrap();
    let to = dir.0.join("game/mods/mod.jar");
    for h in [&a, &a, &b] {
        store.place(h, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), fs::read(store.path(h)).unwrap());
        assert_eq!(fs::read_dir(to.parent().unwrap()).unwrap().count(), 1);
    }
    fs::remove_file(&to).unwrap();
    assert!(store.contains(&b));
    assert!(matches!(store.place(&hash(b"no"), &to), Err(Error::Missing { .. })));
    assert!(!to.exists());
}

#[test]
fn writes_to_a_placed_file_stay_there() {
    let dir = Dir::new("separate");
    let store = dir.store();
    // Big enough that file systems don't keep it with its metadata.
    let bytes = vec![7; 1 << 20];
    let h = store.import(&dir.file("a", &bytes)).unwrap();
    let (one, two) = (dir.0.join("one/a.jar"), dir.0.join("two/a.jar"));
    store.place(&h, &one).unwrap();
    store.place(&h, &two).unwrap();
    overwrite(&one, 0, b"changed");
    assert!(fs::read(store.path(&h)).unwrap() == bytes);
    assert!(fs::read(&two).unwrap() == bytes);
    assert_eq!(store.check(&h).unwrap(), Health::Good);
}

#[test]
fn a_placed_file_has_its_own_time() {
    let dir = Dir::new("time");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"a")).unwrap();
    age(&store.path(&h), 3600);
    let to = dir.0.join("mods/a.jar");
    store.place(&h, &to).unwrap();
    assert!(modified(&to).elapsed().unwrap() < Duration::from_secs(60));
}

#[test]
fn a_folder_in_the_way_is_an_error() {
    let dir = Dir::new("in-the-way");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"a")).unwrap();
    fs::create_dir_all(dir.0.join("mods/a.jar/x")).unwrap();
    assert!(store.place(&h, &dir.0.join("mods/a.jar")).is_err());
    assert_eq!(fs::read_dir(dir.0.join("mods")).unwrap().count(), 1);
}

#[test]
fn check_notices_writes() {
    let dir = Dir::new("check");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"hello")).unwrap();
    assert_eq!(store.check(&h).unwrap(), Health::Good);
    assert_eq!(store.check(&hash(b"no")).unwrap(), Health::Missing);
    let path = store.path(&h);
    age(&path, 10);
    assert_eq!(store.check(&h).unwrap(), Health::Good);
    overwrite(&path, 0, b"J"); // The same size.
    assert_eq!(store.check(&h).unwrap(), Health::Damaged);
    assert!(store.contains(&h), "left there");
    assert_eq!(store.check(&h).unwrap(), Health::Damaged);
    // Importing it again repairs it.
    store.import(&dir.file("a", b"hello")).unwrap();
    assert_eq!(store.check(&h).unwrap(), Health::Good);
}

#[test]
fn check_reads_only_what_changed() {
    let dir = Dir::new("stamp");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"hello")).unwrap();
    let path = store.path(&h);
    age(&path, 10);
    let time = modified(&path);
    assert_eq!(store.check(&h).unwrap(), Health::Good);
    // Wrong, but with the size and time recorded: not read.
    overwrite(&path, 0, b"J");
    set_modified(&path, time);
    assert_eq!(store.check(&h).unwrap(), Health::Good);
    age(&path, 20);
    assert_eq!(store.check(&h).unwrap(), Health::Damaged);
}

#[test]
fn verify_reads_whatever_the_stamp_says() {
    let dir = Dir::new("verify");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"hello")).unwrap();
    assert_eq!(store.verify(&hash(b"no")).unwrap(), Health::Missing);
    let path = store.path(&h);
    age(&path, 10);
    let time = modified(&path);
    assert_eq!(store.verify(&h).unwrap(), Health::Good);
    overwrite(&path, 0, b"J");
    set_modified(&path, time);
    assert_eq!(store.check(&h).unwrap(), Health::Good, "the stamp is the one recorded");
    assert_eq!(store.verify(&h).unwrap(), Health::Damaged);
    assert_eq!(store.check(&h).unwrap(), Health::Damaged, "its stamp isn't trusted any more");
    store.import(&dir.file("a", b"hello")).unwrap();
    assert_eq!(store.verify(&h).unwrap(), Health::Good);
}

/// What was written to just now may be written to again at the same time.
#[test]
fn check_trusts_no_recent_time() {
    let dir = Dir::new("recent");
    let store = dir.store();
    let h = store.import(&dir.file("a", b"hello")).unwrap();
    let path = store.path(&h);
    let time = modified(&path);
    assert_eq!(store.check(&h).unwrap(), Health::Good);
    overwrite(&path, 0, b"J");
    set_modified(&path, time);
    assert_eq!(store.check(&h).unwrap(), Health::Damaged);
}

#[test]
fn stamps() {
    let dir = Dir::new("stamps");
    let file = dir.file("a", b"hello");
    assert_eq!(Stamp::of(&file), None, "too recent");
    set_modified(&file, SystemTime::now() + Duration::from_secs(60));
    assert_eq!(Stamp::of(&file), None, "in the future");
    assert_eq!(Stamp::of(&dir.0.join("nope")), None);
    age(&file, 10);
    let time = modified(&file);
    let stamp = Stamp::of(&file);
    assert!(stamp.is_some());
    assert_eq!(Stamp::of(&file), stamp);
    fs::write(&file, b"longer").unwrap();
    set_modified(&file, time);
    assert_ne!(Stamp::of(&file), stamp);
    fs::write(&file, b"jello").unwrap();
    age(&file, 20);
    assert_ne!(Stamp::of(&file), stamp);
}

#[test]
fn a_download_straight_to_its_path_is_checked_once() {
    let dir = Dir::new("direct");
    let store = dir.store();
    for (bytes, expected) in [(b"good", Health::Good), (b"evil", Health::Damaged)] {
        let h = hash(b"good");
        fs::create_dir_all(store.path(&h).parent().unwrap()).unwrap();
        fs::write(store.path(&h), bytes).unwrap();
        assert_eq!(store.check(&h).unwrap(), expected);
    }
}

#[test]
fn jar_metadata_is_cached() {
    let dir = Dir::new("cache");
    let store = dir.store();
    let h = store.import(&dir.file("a", &fabric("sodium", r#","depends":{"x":">=1 <2"}"#)));
    let h = h.unwrap();
    let first = store.jar(&h).unwrap();
    assert_eq!(first.meta().unwrap().id, "sodium");
    let none = store.import(&dir.file("b", &zip(&[("a.txt", b"a")]))).unwrap();
    assert_eq!(store.jar(&none).unwrap(), Jar::NoMetadata);
    for h in [&h, &none] {
        fs::remove_file(store.path(h)).unwrap();
    }
    assert_eq!(dir.store().jar(&h).unwrap(), first);
    assert_eq!(dir.store().jar(&none).unwrap(), Jar::NoMetadata);
    fs::remove_dir_all(dir.0.join("meta")).unwrap();
    assert!(matches!(store.jar(&h), Err(Error::Missing { .. })));
}

#[test]
fn a_bad_cache_is_ignored() {
    let dir = Dir::new("bad-cache");
    let store = dir.store();
    let h = store.import(&dir.file("a", &fabric("a", ""))).unwrap();
    let hex = h.to_hex();
    let cache = dir.0.join("meta/jars").join(&hex[..2]).join(&hex[2..]);
    for bad in ["", "{", r#"{"format":0,"value":null}"#] {
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::write(&cache, bad).unwrap();
        assert_eq!(store.jar(&h).unwrap().meta().unwrap().id, "a", "{bad}");
    }
}

#[test]
fn a_damaged_jar_is_not_read() {
    let dir = Dir::new("damaged-jar");
    let store = dir.store();
    let h = store.import(&dir.file("a", &fabric("a", ""))).unwrap();
    fs::write(store.path(&h), fabric("evil", "")).unwrap();
    assert!(matches!(store.jar(&h), Err(Error::Damaged { .. })));
}

#[test]
fn bundled_jars_count_as_provided() {
    let inner = bundling("middle", &fabric("inner", r#","provides":["alias"]"#));
    let m = meta(&bundling("outer", &inner));
    let ids: Vec<&str> = m.provided(Side::Client).map(|(id, _)| id).collect();
    assert_eq!(ids, ["outer", "middle", "inner", "alias"]);
    let m = meta(&bundling("outer", &fabric("server", r#","environment":"server""#)));
    assert_eq!(m.provided(Side::Client).count(), 1, "never loaded on a client");
    assert_eq!(m.provided(Side::Server).count(), 2);
    // What a jar for one side bundles is for that side too.
    let json = json("client", r#","environment":"client","jars":[{"file":"a.jar"}]"#);
    let client = zip(&[("fabric.mod.json", json.as_bytes()), ("a.jar", &fabric("inner", ""))]);
    let m = meta(&bundling("outer", &client));
    let on = |side| m.provided(side).map(|(id, _)| id).collect::<Vec<_>>();
    assert_eq!(on(Side::Client), ["outer", "client", "inner"]);
    assert_eq!(on(Side::Server), ["outer"]);
    let m = meta(&bundling("outer", &zip(&[("a.txt", b"a")])));
    assert!(m.provides.is_empty(), "a plain library");
    let m = meta(&fabric("outer", r#","jars":[{"file":"gone.jar"},{"file":"../../x"}]"#));
    assert!(m.provides.is_empty(), "not there");
}

#[test]
fn bad_jars_are_errors() {
    assert!(matches!(read(b""), Err(JarError::Zip(_))));
    assert!(matches!(read(b"not a zip"), Err(JarError::Zip(_))));
    let bad = zip(&[("fabric.mod.json", b"{")]);
    assert!(matches!(read(&bad), Err(JarError::Metadata(_))));
    assert!(matches!(read(&bundling("outer", b"junk")), Err(JarError::Zip(_))));
    let good = fabric("a", "");
    for n in 0..good.len() {
        assert!(read(&good[..n]).is_err(), "cut to {n}");
        let mut flipped = good.clone();
        flipped[n] ^= 0xff;
        let _ = read(&flipped); // Anything but a panic.
    }
}

#[test]
fn jars_are_limited() {
    let long = json("a", &format!(r#","description":"{}""#, "x".repeat(2 << 20)));
    let long = zip(&[("fabric.mod.json", long.as_bytes())]);
    assert!(long.len() < 64 << 10, "small until it's unpacked");
    assert!(matches!(read(&long), Err(JarError::TooLarge(_))));

    let mut deep = fabric("a", "");
    for _ in 0..8 {
        deep = bundling("a", &deep);
    }
    assert!(read(&deep).is_ok());
    assert!(matches!(read(&bundling("a", &deep)), Err(JarError::TooDeep)));

    let many = vec![r#"{"file":"a.jar"}"#; 2049].join(",");
    let many = json("a", &format!(r#","jars":[{many}]"#));
    let many = zip(&[("fabric.mod.json", many.as_bytes()), ("a.jar", &fabric("b", ""))]);
    assert!(matches!(read(&many), Err(JarError::TooMany)));
}
