// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use sunset_pack::*;
use sunset_store::Store;
use sunset_types::{FileHash, Loader, ModKey, Side, VersionId};
use zip::write::{SimpleFileOptions, ZipWriter};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cfpack").join(name);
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

/// A manifest for 1.21.1 and Fabric Loader 0.16.9, as CurseForge writes them,
/// with `change` put over it.
fn manifest(change: Value) -> Value {
    let mut manifest = json!({
        "minecraft": {
            "version": "1.21.1",
            "modLoaders": [{"id": "fabric-0.16.9", "primary": true}],
        },
        "manifestType": "minecraftModpack",
        "manifestVersion": 1,
        "name": "Test Pack",
        "version": "3.4.0",
        "author": "someone",
        "files": [
            {"projectID": 394468, "fileID": 6000001, "required": true, "isLocked": false},
            {"projectID": 453763, "fileID": 7000002, "required": false},
            {"projectID": 238222, "fileID": 8000003},
        ],
        "overrides": "overrides",
    });
    for (key, value) in change.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    manifest
}

fn zip(manifest: &Value, entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("manifest.json", SimpleFileOptions::default()).unwrap();
    zip.write_all(manifest.to_string().as_bytes()).unwrap();
    zip.start_file("modlist.html", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"<ul></ul>").unwrap();
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn read(dir: &Dir, bytes: Vec<u8>, side: Side) -> Result<Pack, Error> {
    read_curseforge(Cursor::new(bytes), &dir.store(), side)
}

fn listed(project: &str, file: &str, optional: bool) -> Listed {
    Listed { project: ModKey::CurseForge(project.into()), file: VersionId::from(file), optional }
}

#[test]
fn reads_a_pack() {
    let dir = Dir::new("reads");
    let entries: [(&str, &[u8]); 4] = [
        ("overrides/config/a.toml", b"a = 1"),
        ("overrides/mods/own.jar", b"jar"),
        ("overrides/mods/readme.txt", b"hi"),
        ("other/config/b.toml", b"not this"),
    ];
    let pack = read(&dir, zip(&manifest(json!({})), &entries), Side::Client).unwrap();
    assert_eq!((pack.name.as_str(), pack.version.as_str()), ("Test Pack", "3.4.0"));
    assert_eq!(pack.game, "1.21.1".into());
    assert_eq!(pack.loader, Some(PackLoader { kind: Loader::Fabric, version: "0.16.9".into() }));
    // What it names is looked up on CurseForge; `required: false` is optional,
    // and none said is required.
    assert_eq!(
        pack.listed,
        [
            listed("394468", "6000001", false),
            listed("453763", "7000002", true),
            listed("238222", "8000003", false),
        ]
    );
    let files: Vec<String> = pack.files.iter().map(|f| f.to.to_string()).collect();
    assert_eq!(files, ["config/a.toml"]);
    assert_eq!(pack.files[0].hash, hash(b"a = 1"));
    assert_eq!(pack.files[0].origin, Origin::Included);
    assert_eq!(pack.mods.len(), 1);
    assert_eq!(pack.mods[0].to.as_str(), "own.jar");
    assert_eq!(pack.left_out, ["mods/readme.txt"]);
    assert!(dir.store().contains(&hash(b"a = 1")));
}

#[test]
fn the_overrides_folder_is_the_one_it_names() {
    let dir = Dir::new("named");
    let entries: [(&str, &[u8]); 2] =
        [("extra/config/a.toml", b"a"), ("overrides/config/b.toml", b"b")];
    let pack = read(&dir, zip(&manifest(json!({"overrides": "extra/"})), &entries), Side::Client);
    let files: Vec<String> = pack.unwrap().files.iter().map(|f| f.to.to_string()).collect();
    assert_eq!(files, ["config/a.toml"]);
    // None said is `overrides`.
    let mut without = manifest(json!({}));
    without.as_object_mut().unwrap().remove("overrides");
    let pack = read(&dir, zip(&without, &entries), Side::Client).unwrap();
    assert_eq!(pack.files[0].to.to_string(), "config/b.toml");
}

#[test]
fn a_project_named_twice_gets_the_later_file() {
    let dir = Dir::new("twice");
    let files = json!([
        {"projectID": 1, "fileID": 10, "required": true},
        {"projectID": 1, "fileID": 11, "required": true},
    ]);
    let pack = read(&dir, zip(&manifest(json!({"files": files})), &[]), Side::Client).unwrap();
    assert_eq!(pack.listed, [listed("1", "11", false)]);
}

#[test]
fn reads_a_pack_for_a_server() {
    let dir = Dir::new("server");
    let entries: [(&str, &[u8]); 2] =
        [("overrides/eula.txt", b"eula=true"), ("overrides/server.properties", b"motd=hi")];
    let pack = read(&dir, zip(&manifest(json!({})), &entries), Side::Server).unwrap();
    let files: Vec<String> = pack.files.iter().map(|f| f.to.to_string()).collect();
    assert_eq!(files, ["server.properties"]);
    assert_eq!(pack.left_out, ["eula.txt"]);
    let ours: [(&str, &[u8]); 1] = [("overrides/sunset/instance.toml", b"x")];
    let error = read(&dir, zip(&manifest(json!({})), &ours), Side::Server).unwrap_err();
    assert!(matches!(error, Error::Ours(_)), "{error}");
}

#[test]
fn vanilla_and_neoforge() {
    let dir = Dir::new("loaders");
    let minecraft =
        |loaders: Value| json!({"minecraft": {"version": "1.21.1", "modLoaders": loaders}});
    let pack = read(&dir, zip(&manifest(minecraft(json!([]))), &[]), Side::Client).unwrap();
    assert_eq!(pack.loader, None);
    let neoforge = minecraft(json!([{"id": "neoforge-21.1.77", "primary": true}]));
    let pack = read(&dir, zip(&manifest(neoforge), &[]), Side::Client).unwrap();
    assert_eq!(pack.loader, Some(PackLoader { kind: Loader::NeoForge, version: "21.1.77".into() }));
}

#[test]
fn refuses_what_it_cant_install() {
    let dir = Dir::new("refuses");
    let refused = |change: Value, entries: &[(&str, &[u8])]| {
        read(&dir, zip(&manifest(change), entries), Side::Client).unwrap_err()
    };
    let loaders = |ids: &[&str]| {
        let loaders: Vec<Value> = ids.iter().map(|id| json!({"id": id})).collect();
        json!({"minecraft": {"version": "1.21.1", "modLoaders": loaders}})
    };
    for loader in ["forge-47.2.0", "quilt-0.26.4"] {
        let error = refused(loaders(&[loader]), &[]);
        assert!(matches!(error, Error::Loader(_)), "{loader}: {error}");
    }
    let error = refused(loaders(&["fabric-0.16.9", "neoforge-21.1.77"]), &[]);
    assert!(matches!(error, Error::Loaders), "{error}");
    let error = refused(json!({"minecraft": {"modLoaders": []}}), &[]);
    assert!(matches!(error, Error::NoGame), "{error}");
    let error = refused(json!({"manifestType": "minecraftWorld"}), &[]);
    assert!(matches!(error, Error::Manifest(_)), "{error}");
    let error = refused(json!({"manifestVersion": 2}), &[]);
    assert!(matches!(error, Error::Format(2)), "{error}");
    let error = refused(json!({}), &[("overrides/../x", b"x")]);
    assert!(matches!(error, Error::Path(_)), "{error}");
    let error = refused(json!({}), &[("overrides/config", b"x"), ("overrides/config/a", b"y")]);
    assert!(matches!(error, Error::Overlap(..)), "{error}");
}

#[test]
fn either_kind_is_read_by_its_index() {
    let dir = Dir::new("either");
    let store = dir.store();
    let curseforge = zip(&manifest(json!({})), &[]);
    let pack = read_pack(Cursor::new(curseforge), &store, Side::Client).unwrap();
    assert_eq!(pack.listed.len(), 3);

    let mut mrpack = ZipWriter::new(Cursor::new(Vec::new()));
    mrpack.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
    let index = json!({
        "formatVersion": 1, "game": "minecraft", "versionId": "1",
        "dependencies": {"minecraft": "1.21.1"},
    });
    mrpack.write_all(index.to_string().as_bytes()).unwrap();
    let mrpack = mrpack.finish().unwrap().into_inner();
    let pack = read_pack(Cursor::new(mrpack), &store, Side::Client).unwrap();
    assert_eq!((pack.game, pack.listed.len()), ("1.21.1".into(), 0));

    let mut neither = ZipWriter::new(Cursor::new(Vec::new()));
    neither.start_file("readme.txt", SimpleFileOptions::default()).unwrap();
    let neither = neither.finish().unwrap().into_inner();
    let error = read_pack(Cursor::new(neither), &store, Side::Client).unwrap_err();
    assert!(matches!(error, Error::NoIndex), "{error}");
}

#[test]
fn a_stored_pack_is_read_once() {
    let dir = Dir::new("stored");
    let store = dir.store();
    let bytes = zip(&manifest(json!({})), &[("overrides/config/a.toml", b"a")]);
    let stored = store.import_from(&mut bytes.as_slice()).unwrap();
    let pack = read_stored(&store, &stored, Side::Client).unwrap();
    assert_eq!(pack.listed.len(), 3);
    assert_eq!(read_before(&store, &stored, Side::Client).unwrap().unwrap(), pack);
}
