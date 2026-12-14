// SPDX-License-Identifier: GPL-2.0-or-later
//! Servers in folders of their own, made from clients and servers, with
//! versions of the game from a local server and mods that are made up.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use sunset_core::*;
use sunset_types::*;

/// For the launcher.
fn export(t: &Test, to: &Path, accept_eula: bool) -> Result<Exported, ExportError> {
    export_with(t, to, ExportOptions { accept_eula, ..ExportOptions::default() })
}

fn standalone(t: &Test, to: &Path, accept_eula: bool) -> Result<Exported, ExportError> {
    let kind = ExportKind::Standalone;
    export_with(t, to, ExportOptions { kind, accept_eula, ..ExportOptions::default() })
}

/// What a standalone folder has of the launcher's, with Fabric 0.19.0 and mods.
const STANDALONE: [&str; 10] = [
    "fabric-server-launch.jar",
    "fabric-server-launcher.properties",
    "libraries/net/fabricmc/fabric-loader/0.19.0/fabric-loader-0.19.0.jar",
    "server.jar",
    "start.bat",
    "start.sh",
    "sunset/instance.lock",
    "sunset/instance.placed",
    "sunset/instance.standalone",
    "sunset/instance.toml",
];

/// These and [`STANDALONE`], in order.
fn and_standalone(paths: &[&str]) -> Vec<String> {
    let mut all: Vec<String> = paths.iter().chain(&STANDALONE).map(|p| (*p).to_owned()).collect();
    all.sort();
    all
}

fn export_with(t: &Test, to: &Path, options: ExportOptions) -> Result<Exported, ExportError> {
    t.launcher.export(t.id(), to.to_owned(), options, |_| {}).wait().unwrap()
}

/// The files in a folder, by their paths.
fn files(folder: &Path) -> Vec<String> {
    fn walk(root: &Path, folder: &Path, found: &mut Vec<String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                found.push(name.replace(std::path::MAIN_SEPARATOR, "/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, &mut found);
    found.sort();
    found
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

/// What is beside the folder, which has to be only the folder.
fn beside(to: &Path) -> Vec<String> {
    let entries = fs::read_dir(to.parent().unwrap()).unwrap();
    entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
}

fn sides(t: &Test, name: &str, client: Support, server: Support) {
    let mut now = t.fake.now();
    for remote in now.versions.get_mut(&key(name)).unwrap() {
        remote.version.sides = Sides { client, server };
    }
}

fn add_mods(t: &Test, names: &[&str]) {
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.mods.extend(names.iter().map(|n| ModSpec::new(key(n))))).unwrap();
}

/// `zoom` needs `lib`; `hud` runs only on clients, and `perf` only on servers.
fn client() -> (Test, Server) {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    let mut now = t.fake.now();
    now.add("hud", 1, "26.1", &[]);
    now.add("perf", 1, "26.1", &[]);
    drop(now);
    sides(&t, "hud", Support::Required, Support::Unsupported);
    sides(&t, "perf", Support::Unsupported, Support::Required);
    add_mods(&t, &["hud", "perf"]);
    t.changed();
    (t, server)
}

fn status(lock: &Lock, name: &str) -> Status {
    lock.mods.iter().find(|m| m.key == key(name)).unwrap().status
}

#[test]
fn a_client_is_exported_as_a_server() {
    let (t, _server) = client();
    let lock = t.lock();
    assert_eq!((status(&lock, "hud"), status(&lock, "perf")), (Status::Active, Status::OtherSide));
    let to = t.folder.join("exports/server");
    let exported = standalone(&t, &to, false).unwrap();
    let expected = and_standalone(&["mods/lib-1.jar", "mods/perf-1.jar", "mods/zoom-1.jar"]);
    assert_eq!(files(&to), expected);
    assert_eq!(fs::read(to.join("server.jar")).unwrap(), server_jar(), "as Mojang serves it");
    let loader = "libraries/net/fabricmc/fabric-loader/0.19.0/fabric-loader-0.19.0.jar";
    assert_eq!(fs::read(to.join(loader)).unwrap(), loader_jar());
    let launch_jar = fs::read(to.join("fabric-server-launch.jar")).unwrap();
    let mut launch_jar = zip::ZipArchive::new(std::io::Cursor::new(launch_jar)).unwrap();
    let mut manifest = String::new();
    let entry = launch_jar.by_name("META-INF/MANIFEST.MF").unwrap();
    std::io::Read::read_to_string(&mut { entry }, &mut manifest).unwrap();
    assert!(manifest.contains("Main-Class: fabric.ServerLauncher\r\n"), "{manifest}");
    assert!(manifest.replace("\r\n ", "").contains(&format!("Class-Path: {loader}\r\n")));
    assert_eq!(read(&to.join("fabric-server-launcher.properties")), "serverJar=server.jar\n");
    assert_eq!(exported.folder, to);
    assert_eq!(exported.java, Some(25));
    assert!(exported.left_out.is_empty());
    let server = exported.lock.as_ref().unwrap();
    assert_eq!(server.game.version, lock.game.version);
    assert_eq!(server.loader, lock.loader);
    assert_eq!(
        (status(server, "hud"), status(server, "perf")),
        (Status::OtherSide, Status::Active)
    );
    assert_eq!(t.lock(), lock, "the instance is as it was");
    assert_eq!(beside(&to), ["server"]);

    let sh = read(&to.join("start.sh"));
    assert!(
        sh.starts_with("#!/bin/sh\n# Minecraft 26.1 server with Fabric Loader 0.19.0,"),
        "{sh}"
    );
    assert!(sh.contains(" -Xmx4G -jar fabric-server-launch.jar nogui \"$@\"\n"), "{sh}");
    let bat = read(&to.join("start.bat"));
    assert!(bat.contains("\"%JAVA%\" -Xmx4G -jar fabric-server-launch.jar nogui %*"), "{bat}");
    assert!(!to.join("eula.txt").exists(), "accepted only when the export says so");

    // A portable server, which the launcher keeps as it is.
    let instance = portable(&t, &to);
    assert!(instance.spec().unwrap().game.standalone);
    assert_eq!(instance.lock().unwrap(), exported.lock);
    let updated = update_portable(&t, &to);
    assert!(matches!(updated.outcome, Outcome::UpToDate { .. }), "{:?}", updated.outcome);
    let busy = |f: &String| f != "sunset/instance.busy";
    assert_eq!(files(&to).into_iter().filter(busy).collect::<Vec<_>>(), expected);
}

#[test]
fn a_client_stays_on_its_versions() {
    let (t, _server) = client();
    bump(&t);
    t.fake.now().add("perf", 2, "26.1", &[]);
    sides(&t, "perf", Support::Unsupported, Support::Required);
    let exported = export(&t, &t.folder.join("out"), false).unwrap();
    let lock = exported.lock.unwrap();
    assert_eq!(lock.game.version, "26.1".into());
    let versions = active(&lock);
    // The client has no version of `perf`, so it gets the newest.
    assert_eq!(versions, pairs(&[("lib", "lib-1"), ("perf", "perf-2"), ("zoom", "zoom-1")]));
}

#[test]
fn a_clients_pack_is_exported_with_its_server_files() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let server = Server::new();
    serve_games(&t, &server);
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    let files_in_pack = vec![
        InPack::listed("mods/zoom-1.jar", now.jar_of("zoom-1")),
        InPack::listed("mods/lib-1.jar", now.jar_of("lib-1")),
        InPack::client_only("mods/hud-1.jar", jar("hud", "1.0", &[])),
        InPack::client_only("config/hud.toml", "hud"),
        InPack::inside("config/a.toml", "one"),
        InPack::for_server("config/a.toml", "server"),
        InPack::for_server("start.sh", "the pack's"),
        InPack::for_server("eula.txt", "eula=true"),
    ];
    now.add_pack("pack", 1, "26.1", files_in_pack);
    drop(now);
    t.changed();
    assert!(t.instance.game().join("config/hud.toml").is_file());

    let to = t.folder.join("server");
    let exported = standalone(&t, &to, false).unwrap();
    let expected = and_standalone(&["config/a.toml", "mods/lib-1.jar", "mods/zoom-1.jar"]);
    assert_eq!(files(&to), expected);
    assert_eq!(read(&to.join("config/a.toml")), "server");
    assert_eq!(exported.left_out, ["start.sh"]);
    assert!(read(&to.join("start.sh")).starts_with("#!/bin/sh\n"), "the launcher's");
}

#[test]
fn a_clients_config_goes_with_it_if_asked() {
    let t = Test::new(&[]);
    t.follow_pack("pack");
    let server = Server::new();
    serve_games(&t, &server);
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    let files_in_pack = vec![
        InPack::client_only("config/hud.toml", "hud"),
        InPack::inside("config/a.toml", "one"),
        InPack::for_server("config/a.toml", "server"),
        InPack::inside("config/b.toml", "b"),
    ];
    now.add_pack("pack", 1, "26.1", files_in_pack);
    drop(now);
    t.changed();
    let config = t.instance.game().join("config");
    fs::write(config.join("a.toml"), "edited a").unwrap();
    fs::write(config.join("b.toml"), "edited b").unwrap();
    fs::create_dir_all(config.join("more")).unwrap();
    fs::write(config.join("more/mine.toml"), "mine").unwrap();

    let without = t.folder.join("without");
    export(&t, &without, false).unwrap();
    assert_eq!(read(&without.join("config/b.toml")), "b", "the pack's");
    assert!(!without.join("config/more").exists());

    let to = t.folder.join("server");
    let options = ExportOptions { config: true, ..ExportOptions::default() };
    let exported = export_with(&t, &to, options).unwrap();
    let config: Vec<String> = files(&to).into_iter().filter(|f| f.starts_with("config/")).collect();
    assert_eq!(config, ["config/a.toml", "config/b.toml", "config/more/mine.toml"]);
    assert_eq!(read(&to.join("config/a.toml")), "server", "the pack's for a server");
    assert_eq!(read(&to.join("config/b.toml")), "edited b");
    assert_eq!(read(&to.join("config/more/mine.toml")), "mine");
    assert_eq!(exported.left_out, ["config/a.toml", "config/hud.toml"]);
}

/// `t`'s instance, made a server.
fn make_server(t: &Test) {
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|spec| spec.game.side = Side::Server).unwrap();
}

#[test]
fn a_server_is_exported_with_its_world() {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    make_server(&t);
    t.changed();
    let game = t.instance.game();
    for (path, text) in [
        ("server.properties", "motd=hi\n"),
        ("eula.txt", "eula=false\n"),
        ("world/level.dat", "level"),
        ("world/session.lock", "☃"),
        ("logs/latest.log", "lines"),
        ("versions/old.jar", "an old server's"),
    ] {
        let path = game.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let to = t.folder.join("server");
    let exported = standalone(&t, &to, true).unwrap();
    let expected = and_standalone(&[
        "eula.txt",
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "server.properties",
        "world/level.dat",
    ]);
    assert_eq!(files(&to), expected);
    assert_eq!(exported.left_out, ["eula.txt", "versions"]);
    assert_eq!(exported.lock, Some(t.lock()));
    let eula = read(&to.join("eula.txt"));
    assert!(eula.contains("when this server was exported") && eula.ends_with("\neula=true\n"));
}

#[test]
fn a_portable_server_is_exported_without_its_launcher_files() {
    let (t, server) = (portable_on_26_1(), Server::new());
    serve_games(&t, &server);
    t.changed();
    let game = t.instance.game();
    fs::create_dir_all(game.join("world")).unwrap();
    fs::write(game.join("world/level.dat"), "level").unwrap();
    let to = t.folder.join("exported");
    let exported = standalone(&t, &to, false).unwrap();
    let expected = and_standalone(&["mods/lib-1.jar", "mods/zoom-1.jar", "world/level.dat"]);
    assert_eq!(files(&to), expected);
    assert_eq!(exported.left_out, ["eula.txt", "sunset"]);

    // Not into itself.
    for inside in [game.join("exports/server"), game.join("world/server")] {
        let error = standalone(&t, &inside, false).unwrap_err();
        assert!(matches!(&error, ExportError::Inside(path) if *path == inside), "{error}");
    }
    assert!(!game.join("exports").exists());
}

#[test]
fn nothing_is_left_of_an_export_that_fails() {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    make_server(&t);
    let to = t.folder.join("exports/server");
    let error = export(&t, &to, false).unwrap_err();
    assert!(matches!(error, ExportError::NotInstalled), "{error}");
    t.changed();

    fs::create_dir_all(&to).unwrap();
    let error = export(&t, &to, false).unwrap_err();
    assert!(matches!(&error, ExportError::Exists(path) if *path == to), "{error}");
    fs::remove_dir(&to).unwrap();

    // Found out once the folder is being made.
    fs::write(t.instance.game().join("server.properties"), "level-name=../elsewhere\n").unwrap();
    let error = export(&t, &to, false).unwrap_err();
    assert!(
        matches!(error, ExportError::Instance(sunset_instance::Error::LevelName(_))),
        "{error}"
    );
    assert!(beside(&to).is_empty(), "{:?}", beside(&to));
}

#[test]
#[cfg(unix)]
fn the_folder_starts_by_itself() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let (t, _server) = client();
    let to = t.folder.join("server");
    standalone(&t, &to, false).unwrap();
    let java = t.folder.join("java");
    fs::write(&java, "#!/bin/sh\npwd -P\necho \"$@\"\n").unwrap();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(to.join("start.sh"))
        .args(["--port", "25566"])
        .env("JAVA", &java)
        .current_dir(&t.folder)
        .output()
        .unwrap();
    assert!(out.status.success());
    let out = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    let to = fs::canonicalize(&to).unwrap();
    let arguments = "-Xmx4G -jar fabric-server-launch.jar nogui --port 25566";
    assert_eq!(lines, [to.to_str().unwrap(), arguments]);
}

/// The portable instance in `folder`.
fn portable(t: &Test, folder: &Path) -> sunset_instance::Instance {
    let id = sunset_instance::InstanceId::portable(folder).unwrap();
    t.launcher.instances().get(&id).unwrap()
}

fn update_portable(t: &Test, folder: &Path) -> Updated {
    let id = sunset_instance::InstanceId::portable(folder).unwrap();
    t.launcher.update(id, |_| {}).wait().unwrap().unwrap()
}

#[test]
fn a_client_is_exported_for_the_launcher() {
    let (t, _server) = client();
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim
        .edit(|spec| {
            spec.java.path = Some("/somewhere/java".into());
            spec.java.memory = Some("6 GiB".parse().unwrap());
        })
        .unwrap();
    drop(claim);
    let to = t.folder.join("server");
    let exported = export(&t, &to, false).unwrap();
    let expected = [
        "mods/lib-1.jar",
        "mods/perf-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "sunset/instance.lock",
        "sunset/instance.placed",
        "sunset/instance.toml",
    ];
    assert_eq!(files(&to), expected);
    assert_eq!((exported.kind, exported.java), (ExportKind::Launcher, None));
    assert!(exported.left_out.is_empty());

    let instance = portable(&t, &to);
    let spec = instance.spec().unwrap();
    assert_eq!(spec.game.side, Side::Server);
    assert_eq!((spec.game.policy, spec.game.version), (GamePolicy::LatestRelease, None));
    assert_eq!(spec.mods, t.instance.spec().unwrap().mods, "not pinned");
    assert_eq!(spec.java.path, None, "this computer's");
    assert_eq!(spec.java.memory, Some("6 GiB".parse().unwrap()));
    assert_eq!(instance.lock().unwrap(), exported.lock);

    // What is in mods/ is the launcher's, and stays as it is.
    let updated = update_portable(&t, &to);
    assert!(matches!(updated.outcome, Outcome::UpToDate { .. }), "{:?}", updated.outcome);
    assert!(updated.imported.added.is_empty() && updated.imported.skipped.is_empty());
    let claim = instance.claim(t.launcher.store()).unwrap();
    claim.assemble(t.launcher.store()).unwrap();
    let busy = |f: &String| f != "sunset/instance.busy";
    assert_eq!(files(&to).into_iter().filter(busy).collect::<Vec<_>>(), expected);

    let sh = read(&to.join("start.sh"));
    assert!(
        sh.starts_with("#!/bin/sh\n# Minecraft 26.1 server with Fabric Loader 0.19.0,"),
        "{sh}"
    );
    assert!(sh.ends_with("exec \"$sunset\" launch . \"$@\"\n"), "{sh}");
    let bat = read(&to.join("start.bat"));
    assert!(bat.ends_with("\"%SUNSET%\" launch . %*\r\n"), "{bat}");
}

#[test]
fn a_server_is_exported_for_the_launcher_as_it_is() {
    let (t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    make_server(&t);
    t.changed();
    let spec_path = t.instance.own().join("instance.toml");
    let text = format!("# Ours.\n{}", read(&spec_path));
    fs::write(&spec_path, &text).unwrap();
    let game = t.instance.game();
    for (path, text) in [("world/level.dat", "level"), ("versions/old.jar", "an old server's")] {
        let path = game.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let to = t.folder.join("server");
    let exported = export(&t, &to, false).unwrap();
    let expected = [
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "sunset/instance.lock",
        "sunset/instance.placed",
        "sunset/instance.toml",
        "versions/old.jar",
        "world/level.dat",
    ];
    assert_eq!(files(&to), expected);
    assert!(exported.left_out.is_empty());
    assert_eq!(read(&to.join("sunset/instance.toml")), text, "with its comments");
    assert_eq!(exported.lock, Some(t.lock()));
}

#[test]
fn an_online_export_has_only_the_spec() {
    let (t, _server) = client();
    let to = t.folder.join("server");
    let options = ExportOptions { kind: ExportKind::Online, ..ExportOptions::default() };
    let exported = export_with(&t, &to, options.clone()).unwrap();
    assert_eq!(files(&to), ["sunset/instance.toml"]);
    assert_eq!((exported.lock, exported.java), (None, None));
    let spec = portable(&t, &to).spec().unwrap();
    assert_eq!(spec.game.side, Side::Server);
    assert_eq!(spec.game.policy, GamePolicy::LatestRelease, "not pinned");
    assert_eq!(spec.mods, t.instance.spec().unwrap().mods);

    // It follows what the client does, so it gets what is newest then.
    bump(&t);
    t.fake.now().add("perf", 2, "26.2", &[]);
    sides(&t, "perf", Support::Unsupported, Support::Required);
    sides(&t, "hud", Support::Required, Support::Unsupported);
    let Outcome::Changed(changed) = update_portable(&t, &to).outcome else { panic!() };
    assert_eq!(changed.change.lock.game.version, "26.2".into());
    let mods = ["mods/lib-2.jar", "mods/perf-2.jar", "mods/zoom-2.jar"];
    portable(&t, &to).claim(t.launcher.store()).unwrap().assemble(t.launcher.store()).unwrap();
    let found: Vec<String> = files(&to).into_iter().filter(|f| f.starts_with("mods/")).collect();
    assert_eq!(found, mods);

    for unfit in [
        ExportOptions { accept_eula: true, ..options.clone() },
        ExportOptions { config: true, ..options },
    ] {
        let error = export_with(&t, &t.folder.join("unfit"), unfit).unwrap_err();
        assert!(matches!(error, ExportError::Unfit(_)), "{error}");
    }
    assert!(!t.folder.join("unfit").exists());
}

#[test]
fn a_client_not_installed_yet_is_exported_online() {
    let t = on_26_1();
    let to = t.folder.join("server");
    let options = ExportOptions { kind: ExportKind::Online, ..ExportOptions::default() };
    export_with(&t, &to, options).unwrap();
    assert_eq!(files(&to), ["sunset/instance.toml"]);
    let error = export(&t, &t.folder.join("full"), false).unwrap_err();
    assert!(matches!(error, ExportError::NotInstalled), "{error}");
}

#[test]
fn the_launcher_goes_with_it_if_asked() {
    let (t, _server) = client();
    let binary = t.folder.join("the-launcher");
    fs::write(&binary, "#!/bin/sh\npwd -P\necho \"$@\"\n").unwrap();
    let options =
        |kind| ExportOptions { kind, binary: Some(binary.clone()), ..ExportOptions::default() };
    let error = export_with(&t, &t.folder.join("unfit"), options(ExportKind::Standalone));
    assert!(matches!(error, Err(ExportError::Unfit(_))), "{error:?}");

    let online = t.folder.join("online");
    export_with(&t, &online, options(ExportKind::Online)).unwrap();
    let exe = format!("sunset/bin/sunset{}", std::env::consts::EXE_SUFFIX);
    let mut expected =
        ["sunset/bin/COPYING", "sunset/bin/SOURCE.txt", &exe, "sunset/instance.toml"];
    expected.sort();
    assert_eq!(files(&online), expected);
    assert!(read(&online.join("sunset/bin/COPYING")).contains("GNU GENERAL PUBLIC LICENSE"));
    let source = read(&online.join("sunset/bin/SOURCE.txt"));
    assert!(source.contains("https://github.com/ccptr/sunset-launcher, as version 0.1.0"));

    let to = t.folder.join("server");
    export_with(&t, &to, options(ExportKind::Launcher)).unwrap();
    assert_eq!(fs::read(to.join(&exe)).unwrap(), fs::read(&binary).unwrap());
    #[cfg(unix)]
    {
        use std::process::Command;
        let run = |path: &str| {
            let out = Command::new(to.join("start.sh"))
                .args(["--update", "skip"])
                .env("PATH", path)
                .current_dir(&t.folder)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let canonical = fs::canonicalize(&to).unwrap();
        let expected = format!("{}\nlaunch . --update skip\n", canonical.display());
        // Its own, over one on the PATH.
        let elsewhere = t.folder.join("path");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("sunset"), "#!/bin/sh\necho \"the PATH's\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let executable = fs::Permissions::from_mode(0o755);
        fs::set_permissions(elsewhere.join("sunset"), executable).unwrap();
        let path = format!("{}:/usr/bin:/bin", elsewhere.display());
        assert_eq!(run(&path), expected);
        fs::remove_dir_all(to.join("sunset/bin")).unwrap();
        assert_eq!(run(&path), "the PATH's\n");
    }
}

#[test]
fn an_export_is_pinned_if_asked() {
    let (t, _server) = client();
    bump(&t);
    let to = t.folder.join("server");
    let options = ExportOptions { pin: true, ..ExportOptions::default() };
    export_with(&t, &to, options).unwrap();
    let spec = portable(&t, &to).spec().unwrap();
    assert_eq!((spec.game.policy, spec.game.version), (GamePolicy::Exact, Some("26.1".into())));
    let zoom = spec.mods.iter().find(|m| m.key == key("zoom")).unwrap();
    assert_eq!(zoom.policy, VersionPolicy::Exact);
    let Outcome::UpToDate { .. } = update_portable(&t, &to).outcome else { panic!() };

    let online = t.folder.join("online");
    let options = ExportOptions { kind: ExportKind::Online, pin: true, ..ExportOptions::default() };
    export_with(&t, &online, options).unwrap();
    assert_eq!(portable(&t, &online).spec().unwrap().game.policy, GamePolicy::Exact);
    let options = ExportOptions { kind: ExportKind::Standalone, pin: true, ..Default::default() };
    let to = t.folder.join("standalone");
    export_with(&t, &to, options).unwrap();
    let spec = portable(&t, &to).spec().unwrap();
    assert_eq!((spec.game.policy, spec.game.standalone), (GamePolicy::Exact, true));

    // Without the lock, there is nothing to pin to.
    let t = on_26_1();
    let options = ExportOptions { kind: ExportKind::Online, pin: true, ..ExportOptions::default() };
    let error = export_with(&t, &t.folder.join("online"), options).unwrap_err();
    assert!(matches!(error, ExportError::NotInstalled), "{error}");
}

#[test]
fn another_computer_takes_the_mods_from_the_folder() {
    let (t, _server) = client();
    let to = t.folder.join("server");
    let exported = export(&t, &to, false).unwrap();
    let elsewhere = on_26_1();
    let store = elsewhere.launcher.store();
    let hashes: Vec<FileHash> = exported
        .lock
        .unwrap()
        .mods
        .iter()
        .filter_map(|m| (m.status == Status::Active).then_some(m.file?))
        .collect();
    assert_eq!(hashes.len(), 3);
    assert!(hashes.iter().all(|h| store.check(h).unwrap() == sunset_store::Health::Missing));

    let instance = portable(&elsewhere, &to);
    let claim = instance.claim(store).unwrap();
    claim.assemble(store).unwrap();
    assert!(hashes.iter().all(|h| store.check(h).unwrap() == sunset_store::Health::Good));
    let mods: Vec<String> = files(&to).into_iter().filter(|f| f.starts_with("mods/")).collect();
    assert_eq!(mods, ["mods/lib-1.jar", "mods/perf-1.jar", "mods/zoom-1.jar"]);
    drop(claim);

    // One that isn't as it was is missing.
    let to = t.folder.join("changed");
    export(&t, &to, false).unwrap();
    fs::write(to.join("mods/zoom-1.jar"), "changed").unwrap();
    let elsewhere = on_26_1();
    let store = elsewhere.launcher.store();
    let claim = portable(&elsewhere, &to).claim(store).unwrap();
    let error = claim.assemble(store).unwrap_err();
    assert!(matches!(&error, sunset_instance::Error::BadFiles(bad) if bad.len() == 1), "{error}");
}

#[test]
fn a_standalone_servers_jars_are_kept_up_to_date() {
    let (t, _server) = client();
    let to = t.folder.join("server");
    standalone(&t, &to, false).unwrap();
    // What Mojang's jar unpacked when it was started.
    fs::create_dir_all(to.join("versions/26.1")).unwrap();
    fs::write(to.join("versions/26.1/server-26.1.jar"), "unpacked").unwrap();
    fs::write(to.join("libraries/unpacked.jar"), "unpacked").unwrap();

    bump(&t);
    t.fake.now().add("perf", 2, "26.2", &[]);
    let updated = update_portable(&t, &to);
    let Outcome::Changed(changed) = &updated.outcome else { panic!("{:?}", updated.outcome) };
    assert!(changed.unplaced.is_none(), "{:?}", changed.unplaced);
    assert!(!to.join("versions").exists(), "an older version's is gone");
    assert!(!to.join("libraries/unpacked.jar").exists());
    // mods/ is assembled when it's launched.
    let expected = and_standalone(&["sunset/instance.lock.prev"]);
    let ours = |f: &String| f != "sunset/instance.busy" && !f.starts_with("mods/");
    assert_eq!(files(&to).into_iter().filter(ours).collect::<Vec<_>>(), expected);
    assert!(read(&to.join("sunset/instance.standalone")).contains("game = \"26.2\""));
    let sh = read(&to.join("start.sh"));
    assert!(sh.starts_with("#!/bin/sh\n# Minecraft 26.2 server with Fabric Loader 0.19.0,"));

    // Back again.
    let id = sunset_instance::InstanceId::portable(&to).unwrap();
    let rolled_back = t.launcher.rollback(id, |_| {}).wait().unwrap().unwrap();
    let RolledBack::Done(changed) = rolled_back else { panic!("{rolled_back:?}") };
    assert!(changed.unplaced.is_none(), "{:?}", changed.unplaced);
    assert!(read(&to.join("sunset/instance.standalone")).contains("game = \"26.1\""));
    assert!(read(&to.join("start.sh")).starts_with("#!/bin/sh\n# Minecraft 26.1 server"));
}

#[test]
fn a_standalone_servers_jars_are_repaired() {
    let (t, _server) = client();
    let to = t.folder.join("server");
    standalone(&t, &to, false).unwrap();
    let jar = to.join("server.jar");
    let size = fs::metadata(&jar).unwrap().len() as usize;
    fs::write(&jar, vec![b'x'; size]).unwrap();
    fs::remove_file(to.join("start.sh")).unwrap();
    let id = sunset_instance::InstanceId::portable(&to).unwrap();
    let repair = |report_only| {
        let options = RepairOptions { report_only, ..RepairOptions::default() };
        t.launcher.repair(id.clone(), options, |_| {}).wait().unwrap().unwrap()
    };

    let found = repair(true);
    assert_eq!((found.damaged, found.missing), (vec![jar.clone()], vec![to.join("start.sh")]));
    assert_eq!(fs::read(&jar).unwrap(), vec![b'x'; size], "only reported");
    // Mojang provides no Java in the tests.
    let no_java =
        matches!(found.game, Some(LaunchError::Prepare(sunset_launch::LaunchError::NoJava { .. })));
    assert!(no_java, "{:?}", found.game);

    let done = repair(false);
    assert_eq!(done.damaged, std::slice::from_ref(&jar));
    assert_eq!(fs::read(&jar).unwrap(), server_jar());
    assert!(to.join("start.sh").is_file());
}

#[test]
fn a_standalone_servers_jars_are_left_out_of_another_kind() {
    let (mut t, server) = (on_26_1(), Server::new());
    serve_games(&t, &server);
    make_server(&t);
    t.changed();
    let to = t.folder.join("standalone");
    standalone(&t, &to, false).unwrap();
    t.instance = portable(&t, &to);
    let again = t.folder.join("again");
    let exported = export(&t, &again, false).unwrap();
    let expected = [
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "sunset/instance.lock",
        "sunset/instance.placed",
        "sunset/instance.toml",
    ];
    assert_eq!(files(&again), expected);
    assert!(!portable(&t, &again).spec().unwrap().game.standalone);
    let mut left_out = exported.left_out.clone();
    left_out.sort();
    assert_eq!(
        left_out,
        [
            "fabric-server-launch.jar",
            "fabric-server-launcher.properties",
            "libraries",
            "server.jar",
            "start.bat",
            "start.sh",
            "sunset",
        ]
    );
}
