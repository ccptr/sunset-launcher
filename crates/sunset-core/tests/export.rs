// SPDX-License-Identifier: GPL-2.0-or-later
//! Servers in folders of their own, made from clients and servers, with
//! versions of the game from a local server and mods that are made up.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use sunset_core::*;
use sunset_types::*;

fn export(t: &Test, to: &Path, accept_eula: bool) -> Result<Exported, ExportError> {
    export_with(t, to, ExportOptions { accept_eula, config: false })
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
    let exported = export(&t, &to, false).unwrap();
    let expected = [
        "mods/lib-1.jar",
        "mods/perf-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "versions/26.1/server-26.1.jar",
    ];
    assert_eq!(files(&to), expected);
    assert_eq!(fs::read(to.join("versions/26.1/server-26.1.jar")).unwrap(), server_jar());
    assert_eq!(exported.folder, to);
    assert_eq!(exported.java, 25);
    assert!(exported.left_out.is_empty());
    let server = &exported.lock;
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
    assert!(sh.contains(" -Xmx4G -cp versions/26.1/server-26.1.jar fabric.Main nogui \"$@\"\n"));
    let bat = read(&to.join("start.bat"));
    assert!(
        bat.contains("\"%JAVA%\" -Xmx4G -cp versions/26.1/server-26.1.jar fabric.Main nogui %*")
    );
    assert!(!to.join("eula.txt").exists(), "accepted only when the export says so");
}

#[test]
fn a_client_stays_on_its_versions() {
    let (t, _server) = client();
    bump(&t);
    t.fake.now().add("perf", 2, "26.1", &[]);
    sides(&t, "perf", Support::Unsupported, Support::Required);
    let exported = export(&t, &t.folder.join("out"), false).unwrap();
    assert_eq!(exported.lock.game.version, "26.1".into());
    let versions = active(&exported.lock);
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
    let exported = export(&t, &to, false).unwrap();
    let expected = [
        "config/a.toml",
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "versions/26.1/server-26.1.jar",
    ];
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
    let options = ExportOptions { accept_eula: false, config: true };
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
    let exported = export(&t, &to, true).unwrap();
    let expected = [
        "eula.txt",
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "server.properties",
        "start.bat",
        "start.sh",
        "versions/26.1/server-26.1.jar",
        "world/level.dat",
    ];
    assert_eq!(files(&to), expected);
    assert_eq!(exported.left_out, ["eula.txt", "versions"]);
    assert_eq!(exported.lock, t.lock());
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
    let exported = export(&t, &to, false).unwrap();
    let expected = [
        "mods/lib-1.jar",
        "mods/zoom-1.jar",
        "start.bat",
        "start.sh",
        "versions/26.1/server-26.1.jar",
        "world/level.dat",
    ];
    assert_eq!(files(&to), expected);
    assert_eq!(exported.left_out, ["eula.txt", "sunset"]);

    // Not into itself.
    for inside in [game.join("exports/server"), game.join("world/server")] {
        let error = export(&t, &inside, false).unwrap_err();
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
    export(&t, &to, false).unwrap();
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
    let arguments = "-Xmx4G -cp versions/26.1/server-26.1.jar fabric.Main nogui --port 25566";
    assert_eq!(lines, [to.to_str().unwrap(), arguments]);
}
