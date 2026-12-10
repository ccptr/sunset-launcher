// SPDX-License-Identifier: GPL-2.0-or-later
//! A dedicated server's files.
mod common;

use std::fs;
use std::io::{Cursor, Write};

use common::*;
use sunset_launch::*;
use sunset_loader::{Profile, ProfileLibrary};
use sunset_mojang::{Arch, Platform, VersionError};
use sunset_net::Checksum;
use sunset_types::Side;
use zip::write::{SimpleFileOptions, ZipWriter};

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// A server as they have been since 1.18, with one library.
fn bundle(library_path: &str) -> Vec<u8> {
    let versions = "aa\t26.9\t26.9/server-26.9.jar\n";
    let libraries = format!("bb\tcom.example:lib:1\t{library_path}\n");
    zip(&[
        ("META-INF/MANIFEST.MF", b"Main-Class: net.minecraft.bundler.Main\r\n"),
        ("META-INF/main-class", b"net.minecraft.server.Main"),
        ("META-INF/versions.list", versions.as_bytes()),
        ("META-INF/libraries.list", libraries.as_bytes()),
        ("META-INF/versions/26.9/server-26.9.jar", b"server"),
        (&format!("META-INF/libraries/{library_path}"), b"library"),
    ])
}

const LIBRARY: &str = "com/example/lib/1/lib-1.jar";

fn server(t: &mut Test, jar: &[u8]) -> GameFiles {
    t.json["downloads"]["server"] = t.server.file("/server.jar", jar);
    GameFiles { side: Side::Server, ..t.game() }
}

#[test]
fn a_bundled_server_is_unpacked_once() {
    let mut t = Test::new();
    // No natives are needed, so it runs where the client doesn't.
    let game = GameFiles {
        platform: Platform { arch: Arch::Arm64, ..LINUX },
        ..server(&mut t, &bundle(LIBRARY))
    };
    let (found, steps) = prepare(|ctx| game.prepare(ctx));
    let found = found.unwrap();
    assert_eq!(steps, [(Step::Version, 1), (Step::Game, 1)]);
    assert_eq!(t.server.asked(), ["/26.9.json", "/server.jar"], "nothing of the client's");

    let unbundled = t.folder.unbundled(&"26.9".parse().unwrap());
    let jars = found.server.unwrap();
    let expected = [
        unbundled.join("versions/26.9/server-26.9.jar"),
        unbundled.join("libraries").join(LIBRARY),
    ];
    assert_eq!(jars.classpath, expected);
    assert_eq!(fs::read(&expected[0]).unwrap(), b"server");
    assert_eq!(fs::read(&expected[1]).unwrap(), b"library");
    assert_eq!(jars.main_class, "net.minecraft.server.Main");
    assert_eq!(found.version.main_class, "net.minecraft.server.Main");
    assert!(found.version.libraries.is_empty(), "the client's");
    assert!(found.version.arguments.game.is_empty() && found.version.arguments.jvm.is_empty());
    assert!(found.version.log_config().is_none());

    let modified = fs::metadata(&expected[0]).unwrap().modified().unwrap();
    let (again, steps) = prepare(|ctx| game.prepare(ctx));
    assert_eq!(again.unwrap().server.unwrap(), jars);
    assert!(steps.is_empty() && t.server.asked().is_empty(), "works without a network");
    assert_eq!(fs::metadata(&expected[0]).unwrap().modified().unwrap(), modified, "left alone");
}

#[test]
fn an_older_server_has_everything_in_it() {
    let mut t = Test::new();
    let jar = zip(&[(
        "META-INF/MANIFEST.MF",
        b"Manifest-Version: 1.0\r\nMain-Class: net.minecraft.server.Main\r\n",
    )]);
    let game = server(&mut t, &jar);
    let found = prepare(|ctx| game.prepare(ctx)).0.unwrap();
    let jars = found.server.unwrap();
    assert_eq!(jars.classpath, [t.folder.server(&"26.9".parse().unwrap())]);
    assert_eq!(found.version.main_class, "net.minecraft.server.Main");
}

#[test]
fn a_loader_starts_the_server_itself() {
    let mut t = Test::new();
    t.server.file("/loader.jar", b"loader");
    let profile = Profile {
        main_class: "net.fabricmc.loader.impl.launch.knot.KnotServer".into(),
        game_arguments: Vec::new(),
        jvm_arguments: vec!["-XX:-UseBASE64Intrinsics".into()],
        libraries: vec![ProfileLibrary {
            name: "net.fabricmc:fabric-loader:0.20.1".parse().unwrap(),
            url: format!("{}/loader.jar", t.server.base),
            checksum: Checksum::Sha1(sha1(b"loader")),
            size: Some(6),
        }],
    };
    let game = GameFiles { profile: Some(profile), ..server(&mut t, &bundle(LIBRARY)) };
    let found = prepare(|ctx| game.prepare(ctx)).0.unwrap();
    assert_eq!(t.server.asked(), ["/26.9.json", "/loader.jar", "/server.jar"]);
    assert_eq!(found.version.main_class, "net.fabricmc.loader.impl.launch.knot.KnotServer");
    assert_eq!(found.version.libraries.len(), 1, "only the loader's");
    assert_eq!(found.server.unwrap().main_class, "net.minecraft.server.Main");
}

#[test]
fn a_version_without_a_server() {
    let t = Test::new();
    let game = GameFiles { side: Side::Server, ..t.game() };
    let error = prepare(|ctx| game.prepare(ctx)).0.unwrap_err();
    assert!(matches!(&error, LaunchError::Version(VersionError::NoServer(id)) if id == "26.9"));
}

#[test]
fn a_bundle_can_not_put_files_elsewhere() {
    for path in ["../../escaped.jar", "/etc/x.jar"] {
        let mut t = Test::new();
        let game = server(&mut t, &bundle(path));
        let error = prepare(|ctx| game.prepare(ctx)).0.unwrap_err();
        assert!(matches!(error, LaunchError::Server { .. }), "{path}: {error}");
        assert!(!t.dir.0.join("escaped.jar").exists());
    }
    let mut t = Test::new();
    let game = server(&mut t, &zip(&[("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\n")]));
    let error = prepare(|ctx| game.prepare(ctx)).0.unwrap_err();
    assert!(error.to_string().contains("no class to start"), "{error}");
}
