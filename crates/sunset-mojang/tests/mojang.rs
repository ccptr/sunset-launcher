// SPDX-License-Identifier: GPL-2.0-or-later
//! Recorded files, some of them shortened. Version JSONs are whole.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use sunset_mojang::*;
use sunset_net::{Checksum, Client, Config};
use sunset_types::{FileName, GameVersionId, VersionKind};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".json"))
    };
}

const LINUX: Platform = Platform { os: Os::Linux, arch: Arch::X86_64, version: None };
const MAC: Platform = Platform { os: Os::MacOs, ..LINUX };
const WINDOWS: Platform = Platform { os: Os::Windows, ..LINUX };

fn version(json: &str) -> VersionInfo {
    VersionInfo::parse(json.as_bytes()).unwrap()
}

fn eras() -> [VersionInfo; 4] {
    [fixture!("1.14"), fixture!("1.17"), fixture!("1.21"), fixture!("26.1")].map(version)
}

fn manifest() -> Manifest {
    serde_json::from_str(fixture!("manifest")).unwrap()
}

fn name(s: &str) -> FileName {
    s.parse().unwrap()
}

fn id(s: &str) -> GameVersionId {
    s.into()
}

/// Answers one request, and gives back its path.
fn serve(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = String::new();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        while reader.read_line(&mut head).unwrap() > 2 {}
        let length = body.len();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        head.split(' ').nth(1).unwrap().to_owned()
    });
    (base, server)
}

fn mojang(base: &str) -> Mojang {
    let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
    Mojang::with_urls(
        Client::new(config),
        &format!("{base}/manifest.json"),
        &format!("{base}/java.json"),
    )
}

#[test]
fn fetches_what_changes() {
    let (base, server) = serve(fixture!("manifest"));
    assert_eq!(mojang(&base).manifest().unwrap(), manifest());
    assert_eq!(server.join().unwrap(), "/manifest.json");
    let (base, server) = serve(fixture!("java"));
    assert!(mojang(&base).java().unwrap().find(&LINUX, &name("java-runtime-epsilon")).is_some());
    assert_eq!(server.join().unwrap(), "/java.json");
}

#[test]
fn only_what_the_launcher_starts_is_offered() {
    let manifest = manifest();
    let games = manifest.game_versions();
    assert_eq!(games.first().unwrap().id, id("26.4-pre-2"));
    assert_eq!(games.last().unwrap().id, id("1.14"));
    assert!(games.iter().all(|g| g.data_version.is_none() && g.fabric_id.is_none()));
    for (version, supported) in [
        ("26.3", true),
        ("1.14", true),
        ("3D Shareware v1.34", false),
        ("1.13.2", false),
        ("2", false),
    ] {
        assert_eq!(manifest.is_supported(&id(version)), supported, "{version}");
    }
    assert_eq!(manifest.get(&id("1.13.2")).unwrap().kind, VersionKind::Release);
    assert_eq!(manifest.get(&id("b1.7.3")).unwrap().kind, VersionKind::OldBeta);
    assert!(manifest.get(&id("2")).is_none());
}

#[test]
fn april_fools() {
    let games = manifest().game_versions();
    let fools: Vec<&str> = games.iter().filter(|g| g.april_fools).map(|g| g.id.as_str()).collect();
    assert_eq!(
        fools,
        [
            "26w14a",
            "25w14craftmine",
            "24w14potato",
            "23w13a_or_b",
            "22w13oneblockatatime",
            "20w14infinite",
        ]
    );
    // Out on those days, but ordinary.
    for version in ["26.1.1-rc-1", "26.1.1", "22w13a", "21w13a"] {
        assert!(games.iter().any(|g| g.id == id(version) && !g.april_fools), "{version}");
    }
}

#[test]
fn an_odd_name_alone_is_no_joke() {
    let mut json: Value = serde_json::from_str(fixture!("manifest")).unwrap();
    json["versions"][0]["id"] = json!("2027 drop 1 preview");
    let manifest: Manifest = serde_json::from_value(json).unwrap();
    assert!(!manifest.game_versions()[0].april_fools, "Mojang renames things at any time");
}

#[test]
fn versions_that_are_not_understood_are_left_out() {
    let change = |field: &str, value: Value| {
        let mut json: Value = serde_json::from_str(fixture!("manifest")).unwrap();
        json["versions"][0][field] = value;
        serde_json::from_value::<Manifest>(json)
    };
    for (field, value) in [("type", json!("experiment")), ("id", json!("../x")), ("id", json!(""))]
    {
        assert_eq!(change(field, value).unwrap().versions[0].id, name("26.3"));
    }
    // But if what is known looks different, nothing can be relied on.
    assert!(change("sha1", json!("x")).is_err());
    assert!(change("url", Value::Null).is_err());
}

#[test]
fn can_be_kept_for_when_there_is_no_network() {
    let manifest = manifest();
    let kept = serde_json::to_string(&manifest).unwrap();
    assert_eq!(serde_json::from_str::<Manifest>(&kept).unwrap(), manifest);
    let java: JavaIndex = serde_json::from_str(fixture!("java")).unwrap();
    let kept = serde_json::to_string(&java).unwrap();
    assert_eq!(serde_json::from_str::<JavaIndex>(&kept).unwrap(), java);
}

#[test]
fn version_jsons_are_checked_by_their_hash() {
    let manifest = manifest();
    let entry = manifest.get(&id("1.14.1 Pre-Release 1")).unwrap();
    let download = entry.download(&Folder::new("m"));
    assert_eq!(download.checksum, Some(Checksum::Sha1(entry.sha1)));
    assert_eq!(download.urls, std::slice::from_ref(&entry.url));
    let file = "1.14.1 Pre-Release 1.json";
    assert_eq!(download.to, Path::new("m/versions/1.14.1 Pre-Release 1").join(file));
}

#[test]
fn what_each_era_needs() {
    let facts = eras().map(|v| {
        let java = (v.java_version.component.to_string(), v.java_version.major_version);
        (v.id.to_string(), java, v.asset_index.id.to_string(), v.main_class)
    });
    let main = || "net.minecraft.client.main.Main".to_owned();
    let expected = [
        ("1.14", ("jre-legacy", 8), "1.14"),
        ("1.17", ("java-runtime-alpha", 16), "1.17"),
        ("1.21", ("java-runtime-delta", 21), "17"),
        ("26.1", ("java-runtime-epsilon", 25), "30"),
    ];
    let expected = expected.map(|(id, (component, major), index)| {
        (id.to_owned(), (component.to_owned(), major), index.to_owned(), main())
    });
    assert_eq!(facts, expected);
}

/// The counts were worked out separately from the recorded files.
#[test]
fn libraries_of_each_era() {
    let counts = eras().map(|version| {
        [LINUX, MAC, WINDOWS].map(|platform| {
            let found = version.libraries(&platform);
            let paths: BTreeSet<&FilePath> = found.classpath.iter().map(|f| &f.path).collect();
            assert_eq!(paths.len(), found.classpath.len(), "nothing twice");
            (found.classpath.len(), found.natives.len())
        })
    });
    assert_eq!(
        counts,
        [
            [(33, 7), (34, 7), (33, 7)],
            [(36, 8), (37, 8), (36, 8)],
            [(56, 0), (63, 0), (70, 0)],
            [(61, 0), (71, 0), (75, 0)],
        ]
    );
}

#[test]
fn libraries_keep_their_order_and_their_rules() {
    let version = version(fixture!("1.17"));
    let lwjgl = |platform| -> Vec<String> {
        let found = version.libraries(&platform);
        let paths = found.classpath.iter().map(|f| f.path.to_string());
        paths.filter(|p| p.starts_with("org/lwjgl/lwjgl/")).collect()
    };
    // It has an older one just for macOS.
    assert_eq!(lwjgl(MAC), ["org/lwjgl/lwjgl/3.2.1/lwjgl-3.2.1.jar"]);
    assert_eq!(lwjgl(LINUX), ["org/lwjgl/lwjgl/3.2.2/lwjgl-3.2.2.jar"]);
    let found = version.libraries(&LINUX);
    let path = |i: usize| found.classpath[i].path.as_str();
    assert_eq!(path(0), "com/mojang/blocklist/1.0.5/blocklist-1.0.5.jar");
    assert_eq!(path(35), "com/mojang/text2speech/1.11.3/text2speech-1.11.3.jar");
}

#[test]
fn natives_to_extract() {
    let version = version(fixture!("1.14"));
    for (platform, file) in [
        (LINUX, "lwjgl-3.2.1-natives-linux.jar"),
        (MAC, "lwjgl-3.2.1-natives-macos.jar"),
        (WINDOWS, "lwjgl-3.2.1-natives-windows.jar"),
    ] {
        let found = version.libraries(&platform);
        assert!(found.natives[0].file.path.as_str().ends_with(file));
        assert!(found.natives.iter().all(|n| n.exclude == ["META-INF/"]));
        let on_classpath = |n: &Native| found.classpath.contains(&n.file);
        assert!(!found.natives.iter().any(on_classpath));
    }
}

#[test]
fn which_platforms_have_natives() {
    let arm = |platform: Platform| Platform { arch: Arch::Arm64, ..platform };
    for version in eras() {
        for platform in [LINUX, MAC, WINDOWS] {
            assert!(version.has_natives_for(&platform), "{} {platform:?}", version.id);
        }
        let since_1_19 = matches!(version.id.as_str(), "1.21" | "26.1");
        assert_eq!(version.has_natives_for(&arm(MAC)), since_1_19, "{}", version.id);
        assert_eq!(version.has_natives_for(&arm(WINDOWS)), since_1_19, "{}", version.id);
        // Mojang makes none.
        assert!(!version.has_natives_for(&arm(LINUX)), "{}", version.id);
    }
}

#[test]
fn natives_kept_from_a_platform_do_not_count() {
    let mut json: Value = serde_json::from_str(fixture!("26.1")).unwrap();
    for library in json["libraries"].as_array_mut().unwrap() {
        if library["name"].as_str().unwrap().starts_with("org.lwjgl:lwjgl:") {
            library["rules"] = json!([{ "action": "allow", "os": { "name": "osx" } }]);
        }
    }
    let version = version(&json.to_string());
    assert!(version.has_natives_for(&MAC));
    assert!(!version.has_natives_for(&LINUX));
}

#[test]
fn game_arguments() {
    let version = version(fixture!("26.1"));
    let game = |features: &[&str]| select(&version.arguments.game, &LINUX, features);
    let plain = game(&[]);
    assert_eq!(plain[..4], ["--username", "${auth_player_name}", "--version", "${version_name}"]);
    assert_eq!(plain[plain.len() - 2..], ["--versionType", "${version_type}"]);
    let with = |features: &[&str]| game(features)[plain.len()..].to_vec();
    assert_eq!(with(&["is_demo_user"]), ["--demo"]);
    assert_eq!(
        with(&["has_custom_resolution", "has_quick_plays_support"]),
        [
            "--width",
            "${resolution_width}",
            "--height",
            "${resolution_height}",
            "--quickPlayPath",
            "${quickPlayPath}",
        ]
    );
}

#[test]
fn jvm_arguments() {
    let [old, _, _, new] = eras();
    let jvm = |v: &VersionInfo, platform: &Platform| -> Vec<String> {
        select(&v.arguments.jvm, platform, &[]).into_iter().map(str::to_owned).collect()
    };
    let common = [
        "-Djava.library.path=${natives_directory}",
        "-Dminecraft.launcher.brand=${launcher_name}",
        "-Dminecraft.launcher.version=${launcher_version}",
        "-cp",
        "${classpath}",
    ];
    assert_eq!(jvm(&old, &LINUX), common);
    assert_eq!(jvm(&old, &MAC), [&["-XstartOnFirstThread"], &common[..]].concat());
    let ten = Platform { version: Some("10.0.22631".into()), ..WINDOWS };
    let dump =
        "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump";
    let windows = [dump, "-Dos.name=Windows 10", "-Dos.version=10.0"];
    assert_eq!(jvm(&old, &ten), [&windows[..], &common[..]].concat());
    assert_eq!(jvm(&old, &WINDOWS), [&windows[..1], &common[..]].concat());
    assert_eq!(jvm(&new, &LINUX)[0], "--sun-misc-unsafe-memory-access=allow");
}

#[test]
fn default_jvm_arguments() {
    let [old, _, _, new] = eras();
    assert!(old.arguments.default_user_jvm.is_empty());
    let defaults = |platform: &Platform| select(&new.arguments.default_user_jvm, platform, &[]);
    let windows = |version: &str| Platform { version: Some(version.into()), ..WINDOWS };
    assert_eq!(defaults(&LINUX)[..2], ["-Xms2G", "-Xmx4G"]);
    assert!(defaults(&LINUX).contains(&"-XX:+UseZGC"));
    assert!(defaults(&windows("10.0.22631")).contains(&"-XX:+UseZGC"));
    assert!(!defaults(&windows("10.0.16299")).contains(&"-XX:+UseZGC"));
    assert!(defaults(&windows("10.0.16299")).contains(&"-XX:+UseG1GC"));
}

/// Rust itself needs Windows 10, so the version is there and one that counts.
#[test]
fn this_computer() {
    let platform = Platform::current().unwrap();
    assert_eq!(platform.version.is_some(), cfg!(windows));
    let [old, _, _, new] = eras();
    let jvm = select(&old.arguments.jvm, &platform, &[]);
    assert_eq!(jvm.contains(&"-Dos.version=10.0"), cfg!(windows));
    let defaults = select(&new.arguments.default_user_jvm, &platform, &[]);
    let collectors = ["-XX:+UseZGC", "-XX:+UseG1GC"];
    assert_eq!(collectors.iter().filter(|c| defaults.contains(c)).count(), 1);
}

#[test]
fn everything_a_version_needs() {
    let version = version(fixture!("1.14"));
    let folder = Folder::new("m");
    let (jars, configs) = (version.jars(&LINUX, &folder), version.configs(&folder));
    assert_eq!((jars.len(), configs.len()), (1 + 33 + 7, 1 + 1));
    let files = [jars, configs].concat();
    assert!(files.iter().all(|f| f.checksum.is_some() && f.size.is_some()));
    let places: BTreeSet<_> = files.iter().map(|f| f.to.clone()).collect();
    assert_eq!(places.len(), files.len());
    let client = files.iter().find(|f| f.to == folder.client(&version.id)).unwrap();
    let sha1 = "7a762a59345c13af7d87111207a93f5a8607f6c0".parse().unwrap();
    assert_eq!(client.checksum, Some(Checksum::Sha1(sha1)));
    for file in [
        "versions/1.14/1.14.jar",
        "libraries/com/mojang/patchy/1.3.9/patchy-1.3.9.jar",
        "libraries/org/lwjgl/lwjgl/3.2.1/lwjgl-3.2.1-natives-linux.jar",
        "assets/indexes/1.14.json",
        "assets/log_configs/client-1.12.xml",
    ] {
        assert!(places.contains(&Path::new("m").join(file)), "{file}");
    }
}

#[test]
fn version_jsons_can_not_write_elsewhere() {
    let change = |pointer: &str, value: &str| {
        let mut json: Value = serde_json::from_str(fixture!("1.14")).unwrap();
        *json.pointer_mut(pointer).unwrap() = json!(value);
        VersionInfo::parse(json.to_string().as_bytes())
    };
    assert!(change("/id", "1.14-changed").is_ok());
    for (pointer, value) in [
        ("/id", "../1.14"),
        ("/assetIndex/id", "a/b"),
        ("/javaVersion/component", ".."),
        ("/logging/client/file/id", "/etc/x"),
        ("/libraries/0/downloads/artifact/path", "../../x.jar"),
        ("/libraries/0/name", "a:../..:1"),
    ] {
        assert!(matches!(change(pointer, value), Err(VersionError::Json(_))), "{pointer}");
    }
}

#[test]
fn versions_from_before_1_13_are_said_to_be_too_old() {
    let old = json!({
        "id": "1.12.2",
        "type": "release",
        "mainClass": "net.minecraft.client.main.Main",
        "minecraftArguments": "--username ${auth_player_name} --version ${version_name}",
        "libraries": [],
    });
    let error = VersionInfo::parse(old.to_string().as_bytes()).unwrap_err();
    assert!(matches!(&error, VersionError::TooOld(id) if id == "1.12.2"), "{error}");
    assert!(matches!(VersionInfo::parse(b"{}"), Err(VersionError::Json(_))));
}

#[test]
fn assets() {
    let index = AssetIndex::parse(fixture!("assets").as_bytes()).unwrap();
    assert_eq!(index.objects.len(), 2);
    let files = index.files();
    assert_eq!(files.len(), 1, "two names for the same file");
    let download = files.first().unwrap().download(&Folder::new("m"));
    let hash = "5ff04807c356f1beed0b86ccf659b44b9983e3fa";
    assert_eq!(download.urls, [format!("https://resources.download.minecraft.net/5f/{hash}")]);
    assert_eq!(download.to, Path::new("m/assets/objects/5f").join(hash));
    assert_eq!(download.size, Some(781));
    assert_eq!(download.checksum, Some(Checksum::Sha1(hash.parse().unwrap())));
}

#[test]
fn java_for_each_platform() {
    let java: JavaIndex = serde_json::from_str(fixture!("java")).unwrap();
    let find = |platform: &Platform, component: &str| {
        java.find(platform, &name(component)).map(|build| build.version.name.clone())
    };
    let arm = |platform: Platform| Platform { arch: Arch::Arm64, ..platform };
    for platform in [LINUX, MAC, WINDOWS, arm(MAC), arm(WINDOWS)] {
        let version = find(&platform, "java-runtime-epsilon");
        assert_eq!(version.as_deref(), Some("25.0.5.1-1"), "{platform:?}");
    }
    assert_eq!(find(&arm(LINUX), "java-runtime-epsilon"), None, "Mojang has none");
    assert_eq!(find(&arm(MAC), "jre-legacy"), None, "listed, but empty");
    assert_eq!(find(&LINUX, "java-runtime-omega"), None);
    assert_ne!(find(&LINUX, "jre-legacy"), find(&MAC, "jre-legacy"));
}

#[test]
fn the_first_java_build_is_used() {
    let mut json: Value = serde_json::from_str(fixture!("java")).unwrap();
    let builds = json["linux"]["java-runtime-epsilon"].as_array_mut().unwrap();
    let mut other = builds[0].clone();
    other["version"]["name"] = json!("other");
    builds.push(other);
    let java: JavaIndex = serde_json::from_value(json).unwrap();
    let build = java.find(&LINUX, &name("java-runtime-epsilon")).unwrap();
    assert_eq!(build.version.name, "25.0.5.1-1");
}

#[test]
fn java_files() {
    let files = JavaFiles::parse(fixture!("jre-linux").as_bytes()).unwrap();
    let folder = Path::new("j");
    assert_eq!(files.java(folder), Some(folder.join("bin/java")));
    let downloads = files.downloads(folder);
    assert_eq!(downloads.len(), 2);
    assert_eq!(downloads[0].to, folder.join("bin/java"));
    assert_eq!(downloads[0].size, Some(12328), "not the compressed one");
    let links: Vec<_> = files
        .iter()
        .filter_map(|(path, entry)| match entry {
            JavaEntry::Link { target } => Some((path.as_str(), target.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(links, [("legal/java.compiler/LICENSE", "../java.base/LICENSE")]);
    let executable = |wanted: &str| {
        files.iter().any(|(path, entry)| {
            path.as_str() == wanted && matches!(entry, JavaEntry::File { executable: true, .. })
        })
    };
    assert!(executable("bin/java"));
    assert!(!executable("legal/java.base/LICENSE"));
}

#[test]
fn java_is_found_on_each_system() {
    let file = json!({
        "type": "file",
        "downloads": {
            "raw": {
                "url": "https://example.com/java",
                "sha1": "5ff04807c356f1beed0b86ccf659b44b9983e3fa",
                "size": 1,
            },
        },
    });
    for path in ["bin/java", "bin/java.exe", "jre.bundle/Contents/Home/bin/java"] {
        let json = json!({ "files": { path: file, "lib/java": file } }).to_string();
        let files = JavaFiles::parse(json.as_bytes()).unwrap();
        assert_eq!(files.java(Path::new("j")), Some(Path::new("j").join(path)));
    }
    let none = json!({ "files": { "bin/java": { "type": "directory" } } }).to_string();
    assert_eq!(JavaFiles::parse(none.as_bytes()).unwrap().java(Path::new("j")), None);
}

fn jar(file: &str, contents: &str) -> Cursor<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(file, SimpleFileOptions::default()).unwrap();
    zip.write_all(contents.as_bytes()).unwrap();
    zip.finish().unwrap()
}

#[test]
fn data_versions_come_from_the_client() {
    let json =
        json!({ "id": "26.3", "world_version": 5023, "pack_version": { "data_major": 121 } });
    assert_eq!(data_version(jar("version.json", &json.to_string())).unwrap(), 5023);
    assert!(matches!(data_version(jar("other.json", "{}")), Err(JarError::Zip(_))));
    assert!(matches!(data_version(jar("version.json", "{}")), Err(JarError::Json(_))));
    assert!(matches!(data_version(Cursor::new(b"not a jar")), Err(JarError::Zip(_))));
    let endless = format!("{{\"world_version\": 1{}}}", " ".repeat(2 << 20));
    assert!(matches!(data_version(jar("version.json", &endless)), Err(JarError::Json(_))));
}
