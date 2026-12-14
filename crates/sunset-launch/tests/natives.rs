// SPDX-License-Identifier: GPL-2.0-or-later
mod common;

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;

use common::*;
use serde_json::json;
use sunset_launch::*;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn jar(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in files {
        match name.ends_with('/') {
            true => zip.add_directory(*name, SimpleFileOptions::default()).unwrap(),
            false => {
                zip.start_file(*name, STORED).unwrap();
                zip.write_all(contents.as_bytes()).unwrap();
            }
        }
    }
    zip.finish().unwrap().into_inner()
}

const STORED: SimpleFileOptions =
    SimpleFileOptions::DEFAULT.compression_method(CompressionMethod::Stored);

/// With LWJGL's natives in a jar of their own, as before 1.19.
fn old(exclude: &[&str], jar: &[u8]) -> Test {
    let mut t = Test::new();
    let mut file = t.server.file("/natives.jar", jar);
    file["path"] = json!("org/lwjgl/lwjgl/3/lwjgl-3-natives-linux.jar");
    t.json["libraries"][0] = json!({
        "name": "org.lwjgl:lwjgl:3",
        "downloads": { "classifiers": { "natives-linux": file } },
        "natives": { "linux": "natives-linux" },
        "extract": { "exclude": exclude },
    });
    t
}

fn run(t: &Test) -> Result<Game, LaunchError> {
    let game = t.game();
    prepare(|ctx| game.prepare(ctx)).0
}

/// Every file below, with forward slashes.
fn files(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        match path.is_dir() {
            true => found.extend(files(&path).into_iter().map(|f| format!("{name}/{f}"))),
            false => found.push(name),
        }
    }
    found.sort();
    found
}

#[test]
fn newer_versions_have_none() {
    let t = Test::new();
    assert_eq!(run(&t).unwrap().natives, None);
    assert!(!t.folder.natives(&"26.9".parse().unwrap(), &LINUX).exists());
}

#[test]
fn extracts_what_is_not_excluded() {
    let jar = jar(&[
        ("META-INF/", ""),
        ("META-INF/MANIFEST.MF", "x"),
        ("liblwjgl.so", "lwjgl"),
        ("a/b/c.so", "c"),
        ("doc/readme", "x"),
    ]);
    let t = old(&["META-INF/", "doc/"], &jar);
    let natives = run(&t).unwrap().natives.unwrap();
    assert_eq!(natives, t.folder.path().join("versions/26.9/natives-linux-x86_64"));
    assert_eq!(files(&natives), ["a/b/c.so", "liblwjgl.so"]);
    assert_eq!(fs::read_to_string(natives.join("liblwjgl.so")).unwrap(), "lwjgl");
}

#[test]
fn only_what_is_missing_or_cut_off_is_written() {
    let t = old(&[], &jar(&[("a.so", "aaa"), ("b.so", "bbb"), ("c.so", "ccc")]));
    let natives = run(&t).unwrap().natives.unwrap();
    fs::write(natives.join("a.so"), "AAA").unwrap();
    fs::write(natives.join("b.so"), "b").unwrap();
    fs::remove_file(natives.join("c.so")).unwrap();
    run(&t).unwrap();
    let read = |name: &str| fs::read_to_string(natives.join(name)).unwrap();
    assert_eq!([read("a.so"), read("b.so"), read("c.so")], ["AAA", "bbb", "ccc"]);
    assert_eq!(files(&natives), ["a.so", "b.so", "c.so"], "nothing left over");
}

#[test]
fn a_full_check_reads_them() {
    let t = old(&[], &jar(&[("a.so", "aaa"), ("b.so", "bbb")]));
    let natives = run(&t).unwrap().natives.unwrap();
    fs::write(natives.join("a.so"), "AAA").unwrap();
    let game = t.game();
    let (found, seen) = prepare_with(Check::Full(&Checked::default()), |ctx| game.prepare(ctx));
    found.unwrap();
    assert_eq!(seen.damaged, [natives.join("a.so")]);
    let read = |name: &str| fs::read_to_string(natives.join(name)).unwrap();
    assert_eq!([read("a.so"), read("b.so")], ["aaa", "bbb"]);
}

#[test]
fn nothing_is_written_elsewhere() {
    for name in ["../x.so", "a/../../x.so", "/x.so", "C:/x.so", "a\\x.so"] {
        let t = old(&[], &jar(&[(name, "x")]));
        let result = run(&t);
        assert!(matches!(result, Err(LaunchError::NativesPath { .. })), "{name}: {result:?}");
    }
}

#[test]
fn a_damaged_jar() {
    let t = old(&[], b"not a jar");
    assert!(matches!(run(&t), Err(LaunchError::Natives { .. })));
    // One byte of its contents is another one.
    let mut bytes = jar(&[("a.so", "contents")]);
    let at = bytes.windows(8).position(|w| w == b"contents").unwrap();
    bytes[at] = b'C';
    let t = old(&[], &bytes);
    assert!(matches!(run(&t), Err(LaunchError::File { .. })));
    assert!(files(&t.folder.natives(&"26.9".parse().unwrap(), &LINUX)).is_empty());
}
