// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha512};
use sunset_pack::*;
use sunset_store::Store;
use sunset_types::{FileHash, Loader, Side};
use zip::write::{SimpleFileOptions, ZipWriter};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mrpack").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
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

/// A file in the index, downloaded from Modrinth.
fn file(path: &str, contents: &str, env: Option<&str>) -> String {
    let env = env.map_or(String::new(), |client| {
        format!(r#","env":{{"client":"{client}","server":"required"}}"#)
    });
    format!(
        r#"{{"path":"{path}","hashes":{{"sha1":"x","sha512":"{}"}},"downloads":["https://cdn.modrinth.com/{path}"],"fileSize":{}{env}}}"#,
        hash(contents.as_bytes()).to_hex(),
        contents.len()
    )
}

fn index(files: &[String], dependencies: &str) -> String {
    format!(
        r#"{{"formatVersion":1,"game":"minecraft","versionId":"3.4.0","name":"Test Pack","summary":"…","files":[{}],"dependencies":{{{dependencies}}}}}"#,
        files.join(",")
    )
}

const FABRIC: &str = r#""minecraft":"1.21.1","fabric-loader":"0.16.9""#;

fn mrpack(index: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
    zip.write_all(index.as_bytes()).unwrap();
    for (name, bytes) in entries {
        if name.ends_with('/') {
            zip.add_directory(*name, SimpleFileOptions::default()).unwrap();
        } else {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
    }
    zip.finish().unwrap().into_inner()
}

fn read(dir: &Dir, bytes: Vec<u8>) -> Result<Pack, Error> {
    read_mrpack(Cursor::new(bytes), &dir.store(), Side::Client)
}

/// A file in the index with where it runs on each side.
fn on_sides(path: &str, contents: &str, client: &str, server: &str) -> String {
    file(path, contents, Some(client))
        .replace(r#""server":"required""#, &format!(r#""server":"{server}""#))
}

fn parts<P>(e: &Entry<P>) -> (&Origin, FileHash, u64) {
    (&e.origin, e.hash, e.size)
}

fn paths<P: ToString>(entries: &[Entry<P>]) -> Vec<String> {
    entries.iter().map(|e| e.to.to_string()).collect()
}

#[test]
fn reads_a_pack() {
    let dir = Dir::new("reads");
    let files = [
        file("mods/sodium.jar", "sodium", None),
        file("mods/server-only.jar", "server", Some("unsupported")),
        file("resourcepacks/fancy.zip", "fancy", Some("optional")),
        file("config/replaced.json", "from the index", Some("required")),
    ];
    let pack = read(
        &dir,
        mrpack(
            &index(&files, FABRIC),
            &[
                ("overrides/", b""),
                ("overrides/config/", b""),
                ("overrides/config/a.json", b"a"),
                ("overrides/config/replaced.json", b"from overrides"),
                ("overrides/options.txt", b"common"),
                ("overrides/mods/bundled.jar", b"bundled"),
                ("overrides/mods/README.txt", b"read me"),
                ("overrides/mods/sub/b.jar", b"b"),
                ("overrides/saves/World/level.dat", b"level"),
                ("client-overrides/options.txt", b"client"),
                ("server-overrides/server.properties", b"server"),
                ("elsewhere/x.txt", b"x"),
            ],
        ),
    )
    .unwrap();

    assert_eq!(pack.name, "Test Pack");
    assert_eq!(pack.version, "3.4.0");
    assert_eq!(pack.game.as_str(), "1.21.1");
    assert_eq!(pack.loader, Some(PackLoader { kind: Loader::Fabric, version: "0.16.9".into() }));
    assert_eq!(paths(&pack.mods), ["sodium.jar", "bundled.jar"]);
    assert_eq!(
        paths(&pack.files),
        [
            "resourcepacks/fancy.zip",
            "config/replaced.json",
            "config/a.json",
            "options.txt",
            "saves/World/level.dat",
        ]
    );
    assert_eq!(pack.left_out, ["mods/README.txt", "mods/sub/b.jar"]);

    let sodium = &pack.mods[0];
    assert_eq!(sodium.hash, hash(b"sodium"));
    assert_eq!(sodium.size, 6);
    assert_eq!(
        sodium.origin,
        Origin::Download(vec!["https://cdn.modrinth.com/mods/sodium.jar".into()])
    );
    assert!(!sodium.optional);
    assert!(pack.files[0].optional);

    // What was inside is in the store, and the later one wins.
    let store = dir.store();
    let file = |path: &str| pack.files.iter().find(|f| f.to.as_str() == path).unwrap();
    let bundled = &pack.mods[1];
    for ((origin, entry_hash, size), contents) in [
        (parts(file("config/replaced.json")), &b"from overrides"[..]),
        (parts(file("options.txt")), b"client"),
        (parts(file("saves/World/level.dat")), b"level"),
        ((&bundled.origin, bundled.hash, bundled.size), b"bundled"),
    ] {
        assert_eq!(*origin, Origin::Included);
        assert_eq!(entry_hash, hash(contents));
        assert_eq!(size, contents.len() as u64);
        assert_eq!(fs::read(store.path(&entry_hash)).unwrap(), contents);
    }
    assert!(!store.contains(&hash(b"server")));
}

#[test]
fn reads_a_pack_for_a_server() {
    let dir = Dir::new("server");
    let files = [
        file("mods/both.jar", "both", None),
        on_sides("mods/sodium.jar", "sodium", "required", "unsupported"),
        on_sides("mods/server-only.jar", "server", "unsupported", "required"),
        on_sides("mods/maybe.jar", "maybe", "required", "optional"),
        // An env without a server says nothing about it.
        file("config/x.json", "x", Some("unsupported")).replace(r#","server":"required""#, ""),
    ];
    let bytes = mrpack(
        &index(&files, FABRIC),
        &[
            ("overrides/options.txt", b"common"),
            ("overrides/config/a.json", b"a"),
            ("client-overrides/options.txt", b"client"),
            ("server-overrides/config/a.json", b"server a"),
            ("server-overrides/server.properties", b"motd=hi"),
            ("server-overrides/EULA.txt", b"eula=true"),
            ("server-overrides/config/eula.txt", b"a mod's"),
        ],
    );
    let store = dir.store();
    let pack = read_mrpack(Cursor::new(bytes.clone()), &store, Side::Server).unwrap();
    assert_eq!(paths(&pack.mods), ["both.jar", "server-only.jar", "maybe.jar"]);
    assert_eq!(pack.mods.iter().map(|m| m.optional).collect::<Vec<_>>(), [false, false, true]);
    assert_eq!(
        paths(&pack.files),
        ["config/x.json", "options.txt", "config/a.json", "server.properties", "config/eula.txt"]
    );
    let a = pack.files.iter().find(|f| f.to.as_str() == "config/a.json").unwrap();
    assert_eq!(a.hash, hash(b"server a"));
    // Only whoever runs it accepts the EULA.
    assert_eq!(pack.left_out, ["EULA.txt"]);
    assert!(!store.contains(&hash(b"client")));

    let client = read(&dir, bytes).unwrap();
    assert_eq!(paths(&client.mods), ["both.jar", "sodium.jar", "maybe.jar"]);
    assert_eq!(paths(&client.files), ["options.txt", "config/a.json"]);
    assert!(client.left_out.is_empty());
}

#[test]
fn a_server_has_no_files_in_the_launchers_folder() {
    let dir = Dir::new("ours");
    let store = dir.store();
    for path in ["server-overrides/sunset/instance.toml", "overrides/Sunset/x"] {
        let bytes = mrpack(&index(&[], FABRIC), &[(path, b"x")]);
        let read = read_mrpack(Cursor::new(bytes.clone()), &store, Side::Server);
        assert!(matches!(read, Err(Error::Ours(_))), "{path}: {read:?}");
        // A client's isn't.
        if path.starts_with("overrides/") {
            read_mrpack(Cursor::new(bytes), &store, Side::Client).unwrap();
        }
    }
    let downloaded = file("sunset/x.json", "x", None);
    let bytes = mrpack(&index(&[downloaded], FABRIC), &[]);
    let read = read_mrpack(Cursor::new(bytes), &store, Side::Server);
    assert!(matches!(read, Err(Error::Ours(_))), "{read:?}");
    // Nor a file whose name only starts like it.
    let bytes = mrpack(&index(&[], FABRIC), &[("overrides/sunset.txt", b"x")]);
    read_mrpack(Cursor::new(bytes), &store, Side::Server).unwrap();
}

#[test]
fn each_side_is_read_once() {
    let dir = Dir::new("sides-once");
    let store = dir.store();
    let pack = mrpack(
        &index(&[], FABRIC),
        &[("client-overrides/a", b"client"), ("server-overrides/a", b"server")],
    );
    let h = stored(&store, &pack);
    let client = read_stored(&store, &h, Side::Client).unwrap();
    assert!(read_before(&store, &h, Side::Server).is_none());
    let server = read_stored(&store, &h, Side::Server).unwrap();
    assert_eq!(client.files[0].hash, hash(b"client"));
    assert_eq!(server.files[0].hash, hash(b"server"));
    assert_eq!(read_before(&store, &h, Side::Client).unwrap().unwrap(), client);
    assert_eq!(read_before(&store, &h, Side::Server).unwrap().unwrap(), server);
}

#[test]
fn a_later_file_replaces_one_that_differs_in_case() {
    let dir = Dir::new("case");
    let files = [file("mods/A.jar", "a", None), file("config/X.json", "x", None)];
    let pack = read(
        &dir,
        mrpack(
            &index(&files, FABRIC),
            &[("overrides/Mods/a.jar", b"mine"), ("client-overrides/config/x.json", b"mine")],
        ),
    )
    .unwrap();
    assert_eq!(paths(&pack.mods), ["a.jar"]);
    assert_eq!(paths(&pack.files), ["config/x.json"]);
    assert_eq!((pack.mods[0].hash, pack.files[0].hash), (hash(b"mine"), hash(b"mine")));
}

#[test]
fn vanilla_and_neoforge() {
    let dir = Dir::new("loaders");
    let pack = read(&dir, mrpack(&index(&[], r#""minecraft":"26.1""#), &[])).unwrap();
    assert_eq!((pack.game.as_str(), pack.loader), ("26.1", None));
    let neoforge = index(&[], r#""minecraft":"26.1","neoforge":"26.1.0.5""#);
    let pack = read(&dir, mrpack(&neoforge, &[])).unwrap();
    assert_eq!(pack.loader.map(|l| l.kind), Some(Loader::NeoForge));
}

#[test]
fn refuses_what_it_cant_install() {
    let dir = Dir::new("refuses");
    let refused =
        |index: String, entries: &[(&str, &[u8])]| read(&dir, mrpack(&index, entries)).unwrap_err();
    let with = |files: &[String]| index(files, FABRIC);

    let no_index = {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("overrides/a", SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap().into_inner()
    };
    assert!(matches!(read(&dir, no_index), Err(Error::NoIndex)));
    assert!(matches!(read(&dir, b"not a zip".to_vec()), Err(Error::Zip(_))));
    assert!(matches!(refused("{".into(), &[]), Error::Index(_)));
    assert!(matches!(
        refused(with(&[]).replace(r#""formatVersion":1"#, r#""formatVersion":2"#), &[]),
        Error::Format(2)
    ));
    assert!(matches!(
        refused(with(&[]).replace(r#""game":"minecraft""#, r#""game":"other""#), &[]),
        Error::NotMinecraft(g) if g == "other"
    ));
    assert!(matches!(refused(index(&[], r#""fabric-loader":"1""#), &[]), Error::NoGame));
    assert!(matches!(
        refused(index(&[], r#""minecraft":"1.20.1","forge":"47.3.0""#), &[]),
        Error::Loader(l) if l == "forge"
    ));
    assert!(matches!(
        refused(index(&[], r#""minecraft":"1.21.1","fabric-loader":"1","quilt-loader":"1""#), &[]),
        Error::Loader(l) if l == "quilt-loader"
    ));
    assert!(matches!(
        refused(index(&[], r#""minecraft":"1.21.1","fabric-loader":"1","neoforge":"1""#), &[]),
        Error::Loaders
    ));

    for path in
        ["../escape.txt", "/etc/passwd", "config/../../x", "C:/x", "a\\\\b", "saves", "a/NUL"]
    {
        let error = refused(with(&[file(path, "x", None)]), &[]);
        assert!(matches!(&error, Error::Path(_)), "{path}: {error}");
    }
    let error = refused(with(&[]), &[("overrides/../x", b"x")]);
    assert!(matches!(error, Error::Path(p) if p == "../x"));

    let no_sha512 = file("a.txt", "a", None).replace("sha512", "sha256");
    assert!(matches!(refused(with(&[no_sha512]), &[]), Error::NoSha512(_)));
    let http = file("a.txt", "a", None).replace("https://", "http://");
    assert!(matches!(refused(with(&[http]), &[]), Error::NotHttps { .. }));
    let nowhere = file("a.txt", "a", None).replace(r#"["https://cdn.modrinth.com/a.txt"]"#, "[]");
    assert!(matches!(refused(with(&[nowhere]), &[]), Error::NoDownload(_)));

    let error = refused(with(&[file("config", "x", None)]), &[("overrides/Config/a.json", b"a")]);
    assert!(
        matches!(error, Error::Overlap(a, b) if a.as_str() == "config" && b.as_str() == "Config/a.json")
    );

    let link = {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(with(&[]).as_bytes()).unwrap();
        zip.add_symlink("overrides/config", "/etc", SimpleFileOptions::default()).unwrap();
        zip.finish().unwrap().into_inner()
    };
    assert!(matches!(read(&dir, link), Err(Error::Link(l)) if l == "overrides/config"));
}

/// Puts a pack into the store, as a download would.
fn stored(store: &Store, bytes: &[u8]) -> FileHash {
    store.import_from(bytes).unwrap()
}

#[test]
fn a_stored_pack_is_read_once() {
    let dir = Dir::new("read-once");
    let store = dir.store();
    let pack = mrpack(&index(&[], FABRIC), &[("overrides/config/a.toml", b"a")]);
    let h = stored(&store, &pack);
    assert!(read_before(&store, &h, Side::Client).is_none());
    let first = read_stored(&store, &h, Side::Client).unwrap();
    // It isn't read again, even with the file gone.
    fs::remove_file(store.path(&h)).unwrap();
    assert_eq!(read_before(&store, &h, Side::Client).unwrap().unwrap(), first);
    assert_eq!(read_stored(&store, &h, Side::Client).unwrap(), first);
    // Unless what it had inside it is no longer in the store.
    fs::remove_file(store.path(&first.files[0].hash)).unwrap();
    assert!(read_before(&store, &h, Side::Client).is_none());
    assert!(matches!(read_stored(&store, &h, Side::Client), Err(Error::Store(_))));
}

#[test]
fn why_a_stored_pack_cant_be_read_is_kept() {
    let dir = Dir::new("unreadable-kept");
    let store = dir.store();
    let h = stored(&store, &mrpack(&index(&[], r#""minecraft":"1.21.1","quilt-loader":"1""#), &[]));
    let why = read_stored(&store, &h, Side::Client).unwrap_err().to_string();
    fs::remove_file(store.path(&h)).unwrap();
    let Some(Err(Error::Before(before))) = read_before(&store, &h, Side::Client) else { panic!() };
    assert_eq!(before, why);
}

#[test]
fn a_damaged_stored_pack_is_not_read() {
    let dir = Dir::new("damaged");
    let store = dir.store();
    let h = stored(&store, &mrpack(&index(&[], FABRIC), &[]));
    fs::write(store.path(&h), b"not a pack").unwrap();
    assert!(matches!(read_stored(&store, &h, Side::Client), Err(Error::Store(_))));
    // Nothing is kept for it.
    assert!(read_before(&store, &h, Side::Client).is_none());
}
