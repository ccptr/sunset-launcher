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

    // Read whole, what was written to with its size kept is unpacked again.
    fs::write(&expected[1], b"LIBRARY").unwrap();
    let (again, seen) = prepare_with(Check::Full(&Checked::default()), |ctx| game.prepare(ctx));
    again.unwrap();
    assert_eq!(seen.damaged, [expected[1].clone()]);
    assert_eq!(fs::read(&expected[1]).unwrap(), b"library");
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
const LAUNCHER: &str = "net.fabricmc.loader.impl.launch.server.FabricServerLauncher";

fn fabric(t: &Test) -> Profile {
    fabric_version(t, "0.20.1")
}

/// Fabric's server profile, with a loader jar that names its server launcher.
fn fabric_version(t: &Test, version: &str) -> Profile {
    let manifest = format!("Manifest-Version: 1.0\r\nMain-Class: {LAUNCHER}\r\n");
    let jar = zip(&[
        ("META-INF/MANIFEST.MF", manifest.as_bytes()),
        ("net/fabricmc/loader/Loader.class", b"loader"),
    ]);
    t.server.file("/loader.jar", &jar);
    Profile {
        main_class: "net.fabricmc.loader.impl.launch.knot.KnotServer".into(),
        game_arguments: Vec::new(),
        jvm_arguments: vec!["-XX:-UseBASE64Intrinsics".into()],
        libraries: vec![ProfileLibrary {
            name: format!("net.fabricmc:fabric-loader:{version}").parse().unwrap(),
            url: format!("{}/loader.jar", t.server.base),
            checksum: Checksum::Sha1(sha1(&jar)),
            size: Some(jar.len() as u64),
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

fn entry(jar: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(jar)).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut text).unwrap();
    text
}

fn made<'a>(folder: &'a ServerFolder, name: &str) -> &'a [u8] {
    let found = folder.made.iter().find(|(path, _)| path == name);
    &found.unwrap_or_else(|| panic!("{name} isn't made")).1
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
    let loader_path = "libraries/net/fabricmc/fabric-loader/0.20.1/fabric-loader-0.20.1.jar";
    let expected = [
        (t.folder.server(&"26.9".parse().unwrap()), SERVER_JAR.to_owned()),
        (t.dir.0.join("mojang").join(loader_path), loader_path.to_owned()),
    ];
    assert_eq!(folder.files, expected, "Mojang's jar as it is served");
    assert_eq!(folder.jar, FABRIC_JAR);
    let launch_jar = made(&folder, FABRIC_JAR);
    assert_eq!(
        entry(launch_jar, "META-INF/MANIFEST.MF").replace("\r\n ", ""),
        format!(
            "Manifest-Version: 1.0\r\nMain-Class: {LAUNCHER}\r\nClass-Path: {loader_path}\r\n\r\n"
        )
    );
    assert_eq!(
        entry(launch_jar, "fabric-server-launch.properties"),
        "launch.mainClass=net.fabricmc.loader.impl.launch.knot.KnotServer\n"
    );
    assert_eq!(made(&folder, FABRIC_PROPERTIES), b"serverJar=server.jar\n");
    assert_eq!(folder.jvm, ["-Xmx2048M", "-XX:-UseBASE64Intrinsics"]);
    assert_eq!(folder.game, ["nogui"]);
    assert_eq!(folder.java.major_version, 25);

    let to = t.dir.0.join("folder");
    fs::create_dir_all(to.join("versions/26.8")).unwrap();
    fs::write(to.join("versions/26.8/server-26.8.jar"), "unpacked by an older one").unwrap();
    fs::write(to.join("world.txt"), "the server's").unwrap();
    let kept = folder.place(&to, "Minecraft 26.9", true, Check::Quick).unwrap();
    assert!(kept.damaged.is_empty(), "{kept:?}");
    assert!(!to.join("versions").exists(), "what an older jar unpacked is gone");
    assert_eq!(fs::read_to_string(to.join("world.txt")).unwrap(), "the server's");
    assert_eq!(fs::read(to.join(SERVER_JAR)).unwrap(), bundle(LIBRARY));
    assert_eq!(fs::read(to.join(FABRIC_JAR)).unwrap(), launch_jar);
    assert!(to.join(loader_path).is_file());
    let script = fs::read_to_string(to.join("start.sh")).unwrap();
    assert!(script.contains(" -jar fabric-server-launch.jar nogui \"$@\""), "{script}");
    assert!(
        fs::read_to_string(to.join("start.bat"))
            .unwrap()
            .contains(" -jar fabric-server-launch.jar nogui %*")
    );

    // What is there as it should be is left alone; what isn't, is put back.
    fs::create_dir_all(to.join("versions/26.9")).unwrap();
    fs::remove_file(to.join(loader_path)).unwrap();
    folder.place(&to, "Minecraft 26.9", false, Check::Quick).unwrap();
    assert!(to.join("versions/26.9").is_dir());
    assert!(to.join(loader_path).is_file());

    // A jar written to with its size kept is only noticed by reading it, which
    // what the launcher makes always is.
    let server_jar = fs::read(to.join(SERVER_JAR)).unwrap();
    fs::write(to.join(SERVER_JAR), vec![b'x'; server_jar.len()]).unwrap();
    fs::write(to.join("start.sh"), "#!/bin/sh\n").unwrap();
    let kept = folder.place(&to, "Minecraft 26.9", false, Check::Quick).unwrap();
    assert_eq!((kept.damaged, kept.missing), (vec![to.join("start.sh")], vec![]));
    fs::remove_file(to.join(FABRIC_PROPERTIES)).unwrap();
    let checked = Checked::default();
    let kept = folder.place(&to, "Minecraft 26.9", false, Check::Report(&checked)).unwrap();
    assert_eq!(kept.damaged, [to.join(SERVER_JAR)]);
    assert_eq!(kept.missing, [to.join(FABRIC_PROPERTIES)]);
    assert!(!to.join(FABRIC_PROPERTIES).exists(), "only reported");
    let kept = folder.place(&to, "Minecraft 26.9", false, Check::Full(&checked)).unwrap();
    assert_eq!(kept.damaged, [to.join(SERVER_JAR)]);
    assert_eq!(fs::read(to.join(SERVER_JAR)).unwrap(), server_jar);
    assert!(to.join(FABRIC_PROPERTIES).is_file());
}

#[test]
fn an_older_loader_has_its_libraries_inside() {
    let mut t = Test::new();
    let files = GameFiles {
        profile: Some(fabric_version(&t, "0.12.5")),
        ..server(&mut t, &bundle(LIBRARY))
    };
    let folder = prepare(|ctx| files.server_folder(&Default::default(), ctx)).0.unwrap();
    let jar = t.folder.server(&"26.9".parse().unwrap());
    assert_eq!(folder.files, [(jar, SERVER_JAR.to_owned())]);
    let launch_jar = made(&folder, FABRIC_JAR);
    assert!(!entry(launch_jar, "META-INF/MANIFEST.MF").contains("Class-Path"));
    assert_eq!(entry(launch_jar, "net/fabricmc/loader/Loader.class"), "loader");
}

#[test]
fn an_older_server_in_a_folder_of_its_own() {
    let mut t = Test::new();
    let jar = zip(&[("META-INF/MANIFEST.MF", b"Main-Class: net.minecraft.server.Main\r\n")]);
    let files = server(&mut t, &jar);
    let folder = prepare(|ctx| files.server_folder(&Default::default(), ctx)).0.unwrap();
    let jar = t.folder.server(&"26.9".parse().unwrap());
    assert_eq!(folder.files, [(jar, SERVER_JAR.to_owned())]);
    assert_eq!(folder.jar, SERVER_JAR);
    assert!(folder.made.is_empty());

    let client = t.game();
    let error = prepare(|ctx| client.server_folder(&Default::default(), ctx)).0.unwrap_err();
    assert!(matches!(error, LaunchError::NotAServer), "{error}");
}
