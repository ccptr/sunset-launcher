// SPDX-License-Identifier: GPL-2.0-or-later
//! Whole command lines, from recorded version JSONs. Every file they need is put
//! in place, empty but of the right size.

mod common;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::*;
use serde_json::Value;
use sunset_launch::*;
use sunset_loader::{Profile, ProfileLibrary};
use sunset_mojang::{Arch, Os, Platform, VersionInfo};
use sunset_net::{Checksum, Download};
use sunset_types::{ByteSize, JavaSpec};

const TOKEN: &str = "eyJhbGciOiJub25lIn0.c2VjcmV0.c2lnbmF0dXJl";

fn session() -> Session {
    Session {
        name: "Alex".into(),
        uuid: "ec561538f3fd461daff5086b22154bce".into(),
        token: Token::new(TOKEN.into()),
        xuid: Some("2535".into()),
        client_id: None,
    }
}

macro_rules! recorded {
    ($name:literal) => {
        include_str!(concat!("../../sunset-mojang/tests/fixtures/", $name, ".json"))
    };
}

struct Launch {
    test: Test,
    runtime: JavaRuntime,
}

/// Sparse, so it takes no space.
fn put(file: &Download) {
    fs::create_dir_all(file.to.parent().unwrap()).unwrap();
    File::create(&file.to).unwrap().set_len(file.size.unwrap_or(1)).unwrap();
}

impl Launch {
    fn new(json: &str, platform: Platform) -> Self {
        Self::with(serde_json::from_str(json).unwrap(), platform, None)
    }

    fn with(mut json: Value, platform: Platform, profile: Option<Profile>) -> Self {
        let mut test = Test::new();
        // These two are compared with their checksums, so they're made up.
        let mut index = test.index(b"{\"objects\": {}}");
        index["id"] = json["assetIndex"]["id"].clone();
        let mut log = test.log(b"<Configuration/>");
        log["file"]["id"] = json["logging"]["client"]["file"]["id"].clone();
        json["assetIndex"] = index;
        json["logging"]["client"] = log;
        // Their natives can't be read, being empty.
        for library in json["libraries"].as_array_mut().unwrap() {
            let natives = library["downloads"].get_mut("classifiers");
            for (_, native) in natives.and_then(Value::as_object_mut).into_iter().flatten() {
                let path = native["path"].clone();
                // The smallest jar there is.
                *native = test.server.file("/natives.jar", &EMPTY_JAR);
                native["path"] = path;
            }
        }
        let mut version = VersionInfo::parse(json.to_string().as_bytes()).unwrap();
        if let Some(profile) = &profile {
            profile.apply(&mut version);
        }
        let natives = version.libraries(&platform).natives;
        let natives: Vec<PathBuf> = natives.iter().map(|n| n.file.place(&test.folder)).collect();
        for file in version.jars(&platform, &test.folder) {
            match natives.contains(&file.to) {
                true => {
                    fs::create_dir_all(file.to.parent().unwrap()).unwrap();
                    fs::write(&file.to, EMPTY_JAR).unwrap();
                }
                false => put(&file),
            }
        }
        test.json = json;
        let java = test.dir.0.join("java");
        fs::write(&java, "").unwrap();
        let mut files = test.game();
        files.entry.id = version.id.clone();
        (files.platform, files.profile) = (platform, profile);
        let runtime = JavaRuntime {
            files,
            java: Java::Own(java),
            options: JavaSpec::default(),
            game_dir: test.dir.0.join("game"),
            natives: test.dir.0.join("natives"),
        };
        Self { test, runtime }
    }

    fn command(&self) -> Result<GameCommand, LaunchError> {
        let (prepared, _) = prepare(|ctx| self.runtime.prepare(ctx));
        Ok(prepared?.command(Some(&session())))
    }

    /// With `<>` for the folder it's all in, and the classpath left out.
    fn line(&self) -> Vec<String> {
        let command = self.command().unwrap();
        let root = self.test.dir.0.to_str().unwrap();
        let arguments = command.arguments().map(|a| {
            let text = a.to_str().unwrap();
            match text.contains(root) {
                true => text.replace(root, "<>").replace('\\', "/"),
                false => text.to_owned(),
            }
        });
        let mut line: Vec<String> = arguments.collect();
        let classpath = line.iter().position(|a| a == "-cp").unwrap() + 1;
        line[classpath] = "…".to_owned();
        line
    }

    fn classpath(&self) -> Vec<String> {
        let command = self.command().unwrap();
        let root = self.test.dir.0.join("mojang");
        let mut arguments = command.arguments().skip_while(|a| *a != "-cp");
        let classpath = arguments.nth(1).unwrap().to_str().unwrap();
        let separator = if cfg!(windows) { ';' } else { ':' };
        let parts = classpath.split(separator);
        parts.map(|p| Path::new(p).strip_prefix(&root).unwrap().to_str().unwrap().into()).collect()
    }
}

const EMPTY_JAR: [u8; 22] = {
    let mut bytes = [0; 22];
    (bytes[0], bytes[1], bytes[2], bytes[3]) = (b'P', b'K', 5, 6);
    bytes
};

const ALEX: [&str; 2] = ["--username", "Alex"];
const ID: [&str; 4] = ["--uuid", "ec561538f3fd461daff5086b22154bce", "--accessToken", TOKEN];

fn strings(parts: &[&[&str]]) -> Vec<String> {
    parts.concat().into_iter().map(str::to_owned).collect()
}

#[test]
fn old_versions() {
    for (json, id, index) in
        [(recorded!("1.14"), "1.14", "1.14"), (recorded!("1.17"), "1.17", "1.17")]
    {
        let natives = format!("-Djava.library.path=<>/mojang/versions/{id}/natives-linux-x86_64");
        let version = format!("-Dminecraft.launcher.version={}", env!("CARGO_PKG_VERSION"));
        let expected = strings(&[
            &["-Xmx4G", &natives, "-Dminecraft.launcher.brand=sunset-launcher", &version],
            &["-cp", "…"],
            &["-Dlog4j.configurationFile=<>/mojang/assets/log_configs/client-1.12.xml"],
            &["net.minecraft.client.main.Main"],
            &ALEX,
            &["--version", id, "--gameDir", "<>/game", "--assetsDir", "<>/mojang/assets"],
            &["--assetIndex", index],
            &ID,
            &["--userType", "msa", "--versionType", "release"],
        ]);
        assert_eq!(Launch::new(json, LINUX).line(), expected);
    }
}

#[test]
fn new_versions() {
    let version = format!("-Dminecraft.launcher.version={}", env!("CARGO_PKG_VERSION"));
    let natives: &[&str] = &[
        "-Djava.library.path=<>/natives",
        "-Djna.tmpdir=<>/natives",
        "-Dorg.lwjgl.system.SharedLibraryExtractPath=<>/natives",
        "-Dio.netty.native.workdir=<>/natives",
        "-Dminecraft.launcher.brand=sunset-launcher",
        &version,
        "-cp",
        "…",
    ];
    let expected = strings(&[
        &["-Xmx4G"],
        natives,
        &["-Dlog4j.configurationFile=<>/mojang/assets/log_configs/client-1.12.xml"],
        &["net.minecraft.client.main.Main"],
        &ALEX,
        &["--version", "1.21", "--gameDir", "<>/game", "--assetsDir", "<>/mojang/assets"],
        &["--assetIndex", "17"],
        &ID,
        &["--clientId", "", "--xuid", "2535", "--userType", "msa", "--versionType", "release"],
    ]);
    assert_eq!(Launch::new(recorded!("1.21"), LINUX).line(), expected);
    let expected = strings(&[
        &["-Xms2G", "-Xmx4G", "-XX:+UseCompactObjectHeaders", "-XX:+AlwaysPreTouch"],
        &["-XX:+UseStringDeduplication", "-XX:+UseZGC"],
        &["--sun-misc-unsafe-memory-access=allow", "--enable-native-access=ALL-UNNAMED"],
        natives,
        &["-Dlog4j.configurationFile=<>/mojang/assets/log_configs/client-1.21.2.xml"],
        &["net.minecraft.client.main.Main"],
        &ALEX,
        &["--version", "26.1", "--gameDir", "<>/game", "--assetsDir", "<>/mojang/assets"],
        &["--assetIndex", "30"],
        &ID,
        &["--clientId", "", "--xuid", "2535", "--versionType", "release"],
    ]);
    assert_eq!(Launch::new(recorded!("26.1"), LINUX).line(), expected);
}

#[test]
fn nothing_is_left_to_fill_in_on_any_platform() {
    let windows = Platform { os: Os::Windows, version: Some("10.0.22631".into()), ..LINUX };
    for json in [recorded!("1.14"), recorded!("1.17"), recorded!("1.21"), recorded!("26.1")] {
        for platform in [LINUX, Platform { os: Os::MacOs, ..LINUX }, windows.clone()] {
            let line = Launch::new(json, platform).line();
            assert!(!line.iter().any(|a| a.contains("${")), "{line:?}");
        }
    }
}

#[test]
fn the_client_comes_last_on_the_classpath() {
    let launch = Launch::new(recorded!("1.14"), LINUX);
    let classpath = launch.classpath();
    assert_eq!(classpath.len(), 33 + 1);
    let first = "libraries/com/mojang/patchy/1.3.9/patchy-1.3.9.jar";
    assert_eq!(Path::new(&classpath[0]), Path::new(first));
    assert_eq!(Path::new(&classpath[33]), Path::new("versions/1.14/1.14.jar"));
    let windows = Launch::new(recorded!("1.14"), Platform { os: Os::Windows, ..LINUX });
    assert_eq!(windows.classpath().len(), 33 + 1);
}

#[test]
fn a_loader() {
    let library = ProfileLibrary {
        name: "net.fabricmc:fabric-loader:0.20.1".parse().unwrap(),
        url: "https://example.com/loader.jar".into(),
        checksum: Checksum::Sha1(sha1(b"")),
        size: None,
    };
    let profile = Profile {
        main_class: "net.fabricmc.loader.impl.launch.knot.KnotClient".into(),
        game_arguments: vec!["--loader".into()],
        jvm_arguments: vec!["-DFabricMcEmu= net.minecraft.client.main.Main ".into()],
        libraries: vec![library],
    };
    let json = serde_json::from_str(recorded!("26.1")).unwrap();
    let launch = Launch::with(json, LINUX, Some(profile));
    let line = launch.line();
    let position = |a: &str| line.iter().position(|b| b == a).unwrap();
    let main = position("net.fabricmc.loader.impl.launch.knot.KnotClient");
    assert!(position("-DFabricMcEmu= net.minecraft.client.main.Main ") < main);
    assert_eq!(line.last().unwrap(), "--loader");
    assert!(!line.iter().any(|a| a == "net.minecraft.client.main.Main"));
    assert!(launch.classpath()[0].ends_with("fabric-loader-0.20.1.jar"));
    assert_eq!(line[main + 4], "26.1");
}

#[test]
fn the_users_memory_and_arguments() {
    let gib = Some(ByteSize(6 << 30));
    let own = Some(vec!["-Xms1G".to_owned(), "-Da=${classpath}".to_owned()]);
    let line = |json, memory, arguments: &Option<Vec<String>>| {
        let mut launch = Launch::new(json, LINUX);
        launch.runtime.options = JavaSpec { path: None, memory, arguments: arguments.clone() };
        launch.line()
    };
    let old = line(recorded!("1.21"), gib, &None);
    assert_eq!(old[0], "-Xmx6144M");
    assert!(old[1].starts_with("-Djava.library.path"));
    let new = line(recorded!("26.1"), gib, &None);
    let expected = ["-XX:+UseCompactObjectHeaders", "-XX:+AlwaysPreTouch"];
    assert_eq!(new[..2], expected);
    assert_eq!(new[3..5], ["-XX:+UseZGC", "-Xmx6144M"]);
    assert_eq!(new.iter().filter(|a| a.starts_with("-Xm")).count(), 1);
    // They're the user's, so they are passed on as they are.
    let both = line(recorded!("26.1"), gib, &own);
    assert_eq!(both[..3], ["-Xms1G", "-Da=${classpath}", "-Xmx6144M"]);
    let only = line(recorded!("26.1"), None, &own);
    assert_eq!(only[..2], ["-Xms1G", "-Da=${classpath}"]);
    assert_eq!(only[2], "--sun-misc-unsafe-memory-access=allow");
}

#[test]
fn the_token_is_not_shown() {
    let launch = Launch::new(recorded!("26.1"), LINUX);
    let (prepared, _) = prepare(|ctx| launch.runtime.prepare(ctx));
    let prepared = prepared.unwrap();
    let command = prepared.command(Some(&session()));
    assert!(command.arguments().any(|a| a == TOKEN));
    for shown in [format!("{command:?}"), format!("{:#?}", session()), format!("{prepared:?}")] {
        assert!(!shown.contains(TOKEN), "{shown}");
    }
    assert!(format!("{command:?}").contains("\"Alex\""));
}

#[cfg(unix)]
#[test]
fn a_folder_java_can_not_use() {
    let mut launch = Launch::new(recorded!("1.21"), LINUX);
    let json = launch.test.json.clone();
    let folder = sunset_mojang::Folder::new(launch.test.dir.0.join("a:b"));
    let version = VersionInfo::parse(json.to_string().as_bytes()).unwrap();
    version.jars(&LINUX, &folder).iter().for_each(put);
    launch.runtime.files.folder = folder;
    assert!(matches!(launch.command(), Err(LaunchError::Separator { .. })));
}

#[test]
fn folders_are_made() {
    let launch = Launch::new(recorded!("26.1"), LINUX);
    launch.command().unwrap();
    assert!(launch.runtime.game_dir.is_dir() && launch.runtime.natives.is_dir());
    let arm = Platform { arch: Arch::Arm64, ..LINUX };
    let launch = Launch {
        runtime: JavaRuntime {
            files: GameFiles { platform: arm, ..launch.runtime.files.clone() },
            game_dir: launch.test.dir.0.join("other"),
            ..launch.runtime.clone()
        },
        ..launch
    };
    assert!(launch.command().is_err());
    assert!(!launch.runtime.game_dir.exists());
}

#[test]
fn what_crashed_launchers_left_is_removed() {
    let launch = Launch::new(recorded!("26.1"), LINUX);
    let folder = launch.test.folder.path().join("libraries/a/b");
    fs::create_dir_all(&folder).unwrap();
    let put = |name: &str, minutes: u64| {
        let path = folder.join(name);
        let file = File::create(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(minutes * 60)).unwrap();
        path
    };
    let old = put(".sunset-1-2.part", 61);
    let kept = [put(".sunset-1-3.part", 50), put("lib.jar", 61), put("x.part", 61)];
    #[cfg(unix)]
    let outside = {
        let outside = launch.test.dir.0.join("outside");
        fs::create_dir(&outside).unwrap();
        let path = outside.join(".sunset-1-2.part");
        fs::rename(put(".sunset-1-4.part", 61), &path).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
        path
    };
    launch.command().unwrap();
    assert!(!old.exists());
    assert!(kept.iter().all(|path| path.exists()));
    #[cfg(unix)]
    assert!(outside.exists(), "links aren't followed");
}
