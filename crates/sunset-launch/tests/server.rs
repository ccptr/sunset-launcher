// SPDX-License-Identifier: GPL-2.0-or-later
//! A dedicated server's files.
mod common;

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf, absolute};
use std::sync::mpsc;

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

/// Fabric's loader, from `t`'s server.
fn fabric(t: &Test) -> Profile {
    t.server.file("/loader.jar", b"loader");
    Profile {
        main_class: "net.fabricmc.loader.impl.launch.knot.KnotServer".into(),
        game_arguments: Vec::new(),
        jvm_arguments: vec!["-XX:-UseBASE64Intrinsics".into()],
        libraries: vec![ProfileLibrary {
            name: "net.fabricmc:fabric-loader:0.20.1".parse().unwrap(),
            url: format!("{}/loader.jar", t.server.base),
            checksum: Checksum::Sha1(sha1(b"loader")),
            size: Some(6),
        }],
    }
}

#[test]
fn a_loader_starts_the_server_itself() {
    let mut t = Test::new();
    let game = GameFiles { profile: Some(fabric(&t)), ..server(&mut t, &bundle(LIBRARY)) };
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

/// A server, with Java in `java`.
fn runtime(t: &Test, files: GameFiles, java: PathBuf) -> JavaRuntime {
    JavaRuntime {
        files,
        java: Java::Own(java),
        options: Default::default(),
        game_dir: t.dir.0.join("game"),
        natives: t.dir.0.join("natives"),
    }
}

#[test]
fn a_server_has_its_own_jars_and_no_window() {
    let mut t = Test::new();
    let files = GameFiles { profile: Some(fabric(&t)), ..server(&mut t, &bundle(LIBRARY)) };
    let java = t.dir.0.join("java");
    fs::write(&java, "").unwrap();
    let runtime = runtime(&t, files, java);
    let command = prepare(|ctx| runtime.prepare(ctx)).0.unwrap().command(None);
    let arguments: Vec<&str> = command.arguments().map(|a| a.to_str().unwrap()).collect();

    let unbundled = t.folder.unbundled(&"26.9".parse().unwrap());
    let loader = t.dir.0.join("mojang/libraries/net/fabricmc/fabric-loader/0.20.1");
    let classpath: Vec<PathBuf> = [
        loader.join("fabric-loader-0.20.1.jar"),
        unbundled.join("versions/26.9/server-26.9.jar"),
        unbundled.join("libraries").join(LIBRARY),
    ]
    .iter()
    .map(|jar| absolute(jar).unwrap())
    .collect();
    let separator = if cfg!(windows) { ";" } else { ":" };
    let classpath: Vec<&str> = classpath.iter().map(|jar| jar.to_str().unwrap()).collect();
    let classpath = classpath.join(separator);
    let expected = [
        "-Xmx4G",
        "-XX:-UseBASE64Intrinsics",
        "-cp",
        &classpath,
        "net.fabricmc.loader.impl.launch.knot.KnotServer",
        "nogui",
    ];
    assert_eq!(arguments, expected);
    assert!(t.dir.0.join("game").is_dir());
    assert!(!t.dir.0.join("natives").exists(), "a server has none");
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(windows)]
fn make_executable(_: &Path) {}

#[test]
fn a_server_reads_its_console() {
    let mut t = Test::new();
    let files = server(&mut t, &bundle(LIBRARY));
    let (name, script) = match cfg!(windows) {
        true => ("java.bat", "@echo off\r\nset /p command=\r\necho ran %command%\r\n"),
        false => ("java", "#!/bin/sh\nread command\necho \"ran $command\"\n"),
    };
    let java = t.dir.0.join(name);
    fs::write(&java, script).unwrap();
    make_executable(&java);
    let runtime = runtime(&t, files, java);
    let command = prepare(|ctx| runtime.prepare(ctx)).0.unwrap().command(None);
    let (tx, rx) = mpsc::channel();
    let log = t.dir.0.join("logs/1.log");
    let mut game = command.spawn(&log, move |line| tx.send(line.text()).unwrap()).unwrap();
    let console = game.console().expect("a server has one");
    console.send("stop\n").unwrap();
    assert!(game.wait().unwrap().success());
    let lines: Vec<String> = rx.try_iter().map(|line| line.trim_end().to_owned()).collect();
    assert_eq!(lines, ["ran stop"]);
    assert!(console.send("stop").is_err(), "it has ended");
}

#[test]
fn a_server_in_a_folder_of_its_own() {
    let mut t = Test::new();
    let files = GameFiles { profile: Some(fabric(&t)), ..server(&mut t, &bundle(LIBRARY)) };
    let options = sunset_types::JavaSpec {
        memory: Some(sunset_types::ByteSize(2 << 30)),
        ..Default::default()
    };
    let folder = prepare(|ctx| files.server_folder(&options, ctx)).0.unwrap();
    let unbundled = t.folder.unbundled(&"26.9".parse().unwrap());
    let loader =
        t.dir.0.join("mojang/libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar");
    let expected = [
        (loader, "libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar"),
        (unbundled.join("versions/26.9/server-26.9.jar"), "versions/26.9/server-26.9.jar"),
        (unbundled.join("libraries").join(LIBRARY), &format!("libraries/{LIBRARY}")),
    ];
    let expected: Vec<(PathBuf, String)> =
        expected.into_iter().map(|(from, to)| (from, to.to_owned())).collect();
    assert_eq!(folder.files, expected);
    for (from, _) in &folder.files {
        assert!(from.is_file(), "{}", from.display());
    }
    assert_eq!(folder.jvm, ["-Xmx2048M", "-XX:-UseBASE64Intrinsics"]);
    assert_eq!(folder.main_class, "net.fabricmc.loader.impl.launch.knot.KnotServer");
    assert_eq!(folder.game, ["nogui"]);
    let script = folder.start_sh("Minecraft 26.9");
    assert!(script.contains(" -cp libraries/net/fabricmc/"), "{script}");
}

#[test]
fn an_older_server_in_a_folder_of_its_own() {
    let mut t = Test::new();
    let jar = zip(&[("META-INF/MANIFEST.MF", b"Main-Class: net.minecraft.server.Main\r\n")]);
    let files = server(&mut t, &jar);
    let folder = prepare(|ctx| files.server_folder(&Default::default(), ctx)).0.unwrap();
    let jar = t.folder.server(&"26.9".parse().unwrap());
    assert_eq!(folder.files, [(jar, "versions/26.9/server-26.9.jar".to_owned())]);
    assert_eq!(folder.main_class, "net.minecraft.server.Main");

    let client = t.game();
    let error = prepare(|ctx| client.server_folder(&Default::default(), ctx)).0.unwrap_err();
    assert!(matches!(error, LaunchError::NotAServer), "{error}");
}
