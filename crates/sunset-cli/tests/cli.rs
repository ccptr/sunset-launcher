// SPDX-License-Identifier: GPL-2.0-or-later
//! The `sunset` command, with folders of its own. Nothing here needs a network.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Folders(PathBuf);

impl Folders {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-cli-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        Self(folder)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&std::env::current_dir().unwrap(), args)
    }

    fn run_in(&self, here: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sunset"))
            .args(args)
            .current_dir(here)
            .env("SUNSET_DATA_DIR", self.0.join("data"))
            .env("SUNSET_CONFIG_DIR", self.0.join("config"))
            // Nor Prism's: every place it is looked for is in here.
            .env("PRISMLAUNCHER_DATA_DIR", self.0.join("prism"))
            .env("HOME", self.0.join("home"))
            .env("XDG_DATA_HOME", self.0.join("home/data"))
            .env("APPDATA", self.0.join("home/appdata"))
            // Whatever would ask a platform finds it unreachable, as offline.
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .output()
            .unwrap()
    }

    /// stdout, if it succeeded.
    fn ok(&self, args: &[&str]) -> String {
        Self::succeeded(args, self.run(args))
    }

    /// stdout, if it succeeded in `here`.
    fn ok_in(&self, here: &Path, args: &[&str]) -> String {
        Self::succeeded(args, self.run_in(here, args))
    }

    fn succeeded(args: &[&str], output: Output) -> String {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// stderr, if it failed.
    fn fails(&self, args: &[&str]) -> String {
        self.fails_in(&std::env::current_dir().unwrap(), args)
    }

    /// stderr, if it failed in `here`.
    fn fails_in(&self, here: &Path, args: &[&str]) -> String {
        let output = self.run_in(here, args);
        assert!(!output.status.success(), "{args:?} succeeded");
        String::from_utf8(output.stderr).unwrap()
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn new_instances_are_listed() {
    let f = Folders::new();
    assert!(f.ok(&["list"]).contains("There are no instances"));
    assert!(f.ok(&["new", "My World", "--loader", "fabric"]).starts_with("Made my-world"));
    f.ok(&["new", "My World", "--game", "26.1"]);
    let list = f.ok(&["list"]);
    let lines: Vec<_> = list.lines().map(|l| l.split_whitespace().collect::<Vec<_>>()).collect();
    assert_eq!(lines.len(), 2, "{list}");
    assert_eq!(lines[0][0], "my-world");
    assert!(list.contains("not installed yet"));
    let spec = fs::read_to_string(f.0.join("data/instances/my-world/instance.toml")).unwrap();
    assert!(spec.contains("kind = \"fabric\""), "{spec}");
}

#[test]
fn an_exact_version_and_snapshots_are_both_policies() {
    let f = Folders::new();
    let error = f.fails(&["new", "x", "--game", "26.1", "--snapshots"]);
    assert!(error.contains("cannot be used with"), "{error}");
}

#[test]
fn without_accounts_nobody_plays() {
    let f = Folders::new();
    assert!(f.ok(&["accounts"]).contains("There are no accounts"));
    f.ok(&["new", "x"]);
    let error = f.fails(&["launch", "x", "--update", "skip"]);
    assert!(error.contains("there is no account to play with"), "{error}");
    let error = f.fails(&["new", "y", "--account", "bob"]);
    assert!(error.contains("there is no account bob"), "{error}");
    let error = f.fails(&["accounts", "import"]);
    assert!(error.contains("Prism Launcher"), "{error}");
    let error = f.fails(&["accounts", "import", "--all"]);
    assert!(error.contains("Prism Launcher"), "{error}");
    let error = f.fails(&["accounts", "import", "bob", "--all"]);
    assert!(error.contains("cannot be used with"), "{error}");
}

/// Two Microsoft accounts whose Prism sign-ins have no token, so Mojang isn't
/// asked about either.
const PRISM_ACCOUNTS: &str = r#"{"formatVersion": 3, "accounts": [
    {"type": "MSA", "profile": {"id": "ec561538f3fd461daff5086b22154bce", "name": "Steve"}},
    {"type": "MSA", "profile": {"id": "6ab4317889fd490597f60f67d9d76fd9", "name": "Alex"}}
]}"#;

#[test]
fn prism_accounts_are_imported_one_or_all() {
    let f = Folders::new();
    let prism = f.0.join("prism");
    fs::create_dir_all(&prism).unwrap();
    fs::write(prism.join("accounts.json"), PRISM_ACCOUNTS).unwrap();
    let error = f.fails(&["accounts", "import"]);
    assert!(error.contains("several accounts") && error.contains("--all"), "{error}");
    let error = f.fails(&["accounts", "import", "steve"]);
    assert!(error.contains("Steve") && !error.contains("Alex"), "{error}");
    let error = f.fails(&["accounts", "import", "--all"]);
    assert!(error.contains("Steve can't be imported"), "{error}");
    assert!(error.contains("Alex can't be imported"), "{error}");
}

#[test]
fn the_loader_is_set_for_the_next_update() {
    let f = Folders::new();
    f.ok(&["new", "x"]);
    let set = f.ok(&["loader", "x", "fabric"]);
    assert!(set.starts_with("x runs the latest Fabric from its next update."), "{set}");
    assert!(f.ok(&["loader", "x", "fabric"]).contains("already runs the latest Fabric"));
    assert!(f.ok(&["loader", "x", "vanilla"]).starts_with("x runs vanilla"));
    let error = f.fails(&["loader", "x", "none", "--version", "0.19.0"]);
    assert!(error.contains("leave out --version"), "{error}");
    assert!(f.fails(&["loader", "nope", "fabric"]).contains("there is no instance nope"));
}

#[test]
fn an_instance_is_shown_before_it_is_installed() {
    let f = Folders::new();
    f.ok(&["new", "Snaps", "--snapshots", "--loader", "fabric"]);
    let shown = f.ok(&["show", "snaps"]);
    assert!(shown.starts_with("Snaps (snaps)\n  In "), "{shown}");
    assert!(shown.contains("  Minecraft, not installed yet, following the latest snapshot.\n"));
    assert!(shown.contains("  Fabric, not installed yet, following the latest.\n"));
    assert!(shown.contains("It has no mods or packs. `sunset add snaps <project>` adds them."));
    assert!(f.fails(&["show", "nope"]).contains("there is no instance nope"));
}

#[test]
fn what_an_instance_has_is_removed_by_its_key() {
    let f = Folders::new();
    f.ok(&["new", "x", "--loader", "fabric"]);
    let spec = f.0.join("data/instances/x/instance.toml");
    let mut text = fs::read_to_string(&spec).unwrap();
    text.push_str("\n[[mod]]\nsource = \"modrinth\"\nproject = \"AANobbMI\"\n");
    fs::write(&spec, text).unwrap();
    assert!(f.ok(&["show", "x"]).contains("modrinth:AANobbMI  not installed yet"));
    let removed = f.ok(&["remove", "x", "mr:AANobbMI"]);
    assert_eq!(removed, "Removed modrinth:AANobbMI (mod).\n", "nothing to take out yet");
    assert!(!fs::read_to_string(&spec).unwrap().contains("AANobbMI"));
    let local = format!("local:{}", "0".repeat(128));
    let error = f.fails(&["remove", "x", &local]);
    assert!(error.contains("isn't in the instance"), "{error}");
}

#[test]
fn what_an_instance_has_is_turned_off_and_on_by_its_key() {
    let f = Folders::new();
    f.ok(&["new", "x", "--loader", "fabric"]);
    let spec = f.0.join("data/instances/x/instance.toml");
    let mut text = fs::read_to_string(&spec).unwrap();
    text.push_str("\n[[mod]]\nsource = \"modrinth\"\nproject = \"AANobbMI\"\n");
    fs::write(&spec, text).unwrap();
    let off = f.ok(&["disable", "x", "mr:AANobbMI"]);
    assert_eq!(off, "Turned off modrinth:AANobbMI (mod).\n", "nothing to take out yet");
    assert!(fs::read_to_string(&spec).unwrap().contains("enabled = false"));
    assert!(f.ok(&["show", "x"]).contains("modrinth:AANobbMI  turned off"));
    let again = f.ok(&["disable", "x", "mr:AANobbMI"]);
    assert_eq!(again, "modrinth:AANobbMI (mod) was already off.\n");
    let on = f.ok(&["enable", "x", "mr:AANobbMI"]);
    assert_eq!(on, "Turned on modrinth:AANobbMI (mod).\n");
    assert!(!fs::read_to_string(&spec).unwrap().contains("enabled = false"));
    let local = format!("local:{}", "0".repeat(128));
    let error = f.fails(&["enable", "x", &local]);
    assert!(error.contains("isn't in the instance"), "{error}");
}

/// A Fabric mod's jar, with nothing in it but its metadata.
fn jar(id: &str) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
    let json = format!(r#"{{"schemaVersion":1,"id":"{id}","version":"1.0"}}"#);
    zip.write_all(json.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

#[test]
fn a_local_jar_is_added_by_its_path() {
    let f = Folders::new();
    f.ok(&["new", "x", "--loader", "fabric"]);
    let here = f.0.join("here");
    fs::create_dir_all(&here).unwrap();
    fs::write(here.join("mine.jar"), jar("mine")).unwrap();
    let added = f.ok_in(&here, &["add", "x", "mine.jar"]);
    assert_eq!(added, "Added mine.jar (mod).\n`sunset update x` installs them.\n");
    let spec = fs::read_to_string(f.0.join("data/instances/x/instance.toml")).unwrap();
    assert!(spec.contains("source = \"local\"") && spec.contains("file-name = \"mine.jar\""));
    assert!(f.ok(&["show", "x"]).contains("mine.jar"));
    let marked = f.ok(&["mark", "x", "required", "mine.jar"]);
    assert_eq!(marked, "mine.jar (mod) is marked required now.\n");
    fs::write(here.join("readme.zip"), jar("mine")).unwrap();
    let error = f.fails_in(&here, &["add", "x", "readme.zip"]);
    assert!(error.contains("neither a mod"), "{error}");
}

#[test]
fn a_mod_is_marked_by_its_key() {
    let f = Folders::new();
    f.ok(&["new", "x", "--loader", "fabric"]);
    let spec = f.0.join("data/instances/x/instance.toml");
    let mut text = fs::read_to_string(&spec).unwrap();
    text.push_str("\n[[mod]]\nsource = \"modrinth\"\nproject = \"AANobbMI\"\n");
    fs::write(&spec, text).unwrap();
    let required = f.ok(&["mark", "x", "required", "mr:AANobbMI"]);
    assert_eq!(required, "modrinth:AANobbMI (mod) is marked required now.\n");
    assert!(fs::read_to_string(&spec).unwrap().contains("droppable = \"no\""));
    assert!(f.ok(&["show", "x"]).contains("modrinth:AANobbMI  not installed yet; marked required"));
    let again = f.ok(&["mark", "x", "required", "mr:AANobbMI"]);
    assert_eq!(again, "modrinth:AANobbMI (mod) was already marked required.\n");
    let auto = f.ok(&["mark", "x", "auto", "mr:AANobbMI"]);
    assert_eq!(auto, "modrinth:AANobbMI (mod) is guessed about again.\n");
    assert!(!fs::read_to_string(&spec).unwrap().contains("droppable"));
}

#[test]
fn the_game_version_is_changed_and_snapshots_are_warned_about() {
    let f = Folders::new();
    let made = f.ok(&["new", "x", "--snapshots"]);
    assert!(made.contains("Few mods support snapshots"), "{made}");
    let spec = f.0.join("data/instances/x/instance.toml");
    let same = f.ok(&["game", "x", "snapshot"]);
    assert_eq!(same, "x already follows the latest snapshot: nothing changed.\n");
    let latest = f.ok(&["game", "x", "latest"]);
    assert!(latest.starts_with("x follows the latest release from its next update."));
    assert!(!latest.contains("snapshots"), "{latest}");
    assert!(fs::read_to_string(&spec).unwrap().contains("policy = \"latest-release\""));
    let error = f.fails(&["game", "x", "pack"]);
    assert!(error.contains("no modpack to follow"), "{error}");
}

#[test]
fn deleting_is_asked_about_or_said_with_yes() {
    let f = Folders::new();
    f.ok(&["new", "x"]);
    let error = f.fails(&["delete", "x"]);
    assert!(error.contains("no terminal to ask in, so nothing was deleted: --yes"), "{error}");
    assert!(f.ok(&["list"]).starts_with("x "));
    assert_eq!(f.ok(&["delete", "x", "--yes"]), "Deleted x.\n");
    assert!(f.ok(&["list"]).contains("There are no instances"));
    assert!(!f.0.join("data/instances/x").exists());
    assert!(f.fails(&["delete", "x", "-y"]).contains("there is no instance x"));

    // A server in a folder of its own keeps its own files.
    let mine = f.0.join("mine");
    f.ok(&["new", "Mine", "--server", "--accept-eula", "--in", mine.to_str().unwrap()]);
    let deleted = f.ok_in(&mine, &["delete", ".", "-y"]);
    assert!(deleted.starts_with(". has no launcher files any more"), "{deleted}");
    assert!(!mine.join("sunset").exists() && mine.join("eula.txt").is_file());
}

#[test]
fn unknown_instances_are_errors() {
    let f = Folders::new();
    assert!(f.fails(&["launch", "nope"]).contains("there is no instance nope"));
    assert!(f.fails(&["add", "nope", "sodium"]).contains("there is no instance nope"));
    assert!(f.fails(&["update", "nope"]).contains("nope"));
    // Not an id at all.
    assert!(f.fails(&["launch", ".b"]).contains("invalid value"));
    // A path, to nothing.
    assert!(f.fails(&["launch", "a/b"]).contains("a/b"));
}

#[test]
fn what_was_never_updated_has_nothing_to_roll_back_to() {
    let f = Folders::new();
    f.ok(&["new", "Fresh"]);
    let error = f.fails(&["rollback", "fresh"]);
    assert!(error.contains("fresh has nothing to roll back to"), "{error}");
    assert!(f.ok(&["resume", "fresh"]).contains("wasn't held"));
    assert!(f.fails(&["rollback", "nope"]).contains("there is no instance nope"));
}

#[test]
fn what_isnt_installed_has_nothing_to_repair() {
    let f = Folders::new();
    assert!(f.ok(&["repair"]).contains("There are no instances to repair."));
    f.ok(&["new", "Fresh"]);
    let all = f.ok(&["repair", "--check"]);
    assert!(all.contains("fresh isn't installed yet, so there is nothing to repair."), "{all}");
    let error = f.fails(&["repair", "fresh"]);
    assert!(error.contains("fresh can't be repaired: fresh isn't installed yet"), "{error}");
    assert!(f.fails(&["repair", "nope"]).contains("there is no instance nope"));
}

/// A server in a folder of its own, named by its path from wherever it's used.
#[test]
fn portable_servers_are_paths() {
    let f = Folders::new();
    let servers = f.0.join("servers");
    fs::create_dir_all(servers.join("mine/world")).unwrap();
    fs::write(servers.join("mine/server.properties"), "level-name=world\n").unwrap();
    let mine = servers.join("mine");
    // How it's shown: with the platform's separator.
    let shown = Path::new(".").join("mine").display().to_string();
    assert!(f.fails(&["new", "Mine", "--in", "x"]).contains("--server"));
    let made = f.ok_in(&servers, &["new", "Mine", "--server", "--accept-eula", "--in", "mine"]);
    assert!(made.starts_with("Made a server in "), "{made}");
    assert!(made.contains(&format!("`sunset launch {shown}`")), "{made}");
    assert!(mine.join("sunset/instance.toml").is_file());
    assert!(mine.join("eula.txt").is_file());
    let properties = fs::read_to_string(mine.join("server.properties")).unwrap();
    assert_eq!(properties, "level-name=world\n", "a server's own is kept");
    let again = f.fails_in(&servers, &["new", "Mine", "--server", "--accept-eula", "--in", "mine"]);
    assert!(again.contains("is an instance already"), "{again}");

    // Listed from in it, not elsewhere.
    assert!(f.ok_in(&servers, &["list"]).contains("There are no instances"));
    let list = f.ok_in(&mine.join("world"), &["list"]);
    assert!(list.starts_with(".. "), "{list}");
    assert!(list.contains("Mine (server)  not installed yet"), "{list}");
    assert!(f.ok_in(&mine, &["list"]).starts_with(". "));

    // By its path, but not by its folder's name.
    let set = f.ok_in(&servers, &["loader", "./mine", "fabric"]);
    assert!(set.starts_with(&format!("{shown} runs the latest Fabric")), "{set}");
    assert!(set.contains(&format!("`sunset update {shown}`")), "{set}");
    assert!(f.ok_in(&mine, &["loader", ".", "vanilla"]).starts_with(". runs vanilla"));
    let by_name = f.fails_in(&servers, &["loader", "mine", "fabric"]);
    assert!(by_name.contains("there is no instance mine"), "{by_name}");
    let error = f.fails_in(&servers, &["rollback", "./mine"]);
    assert!(error.contains("mine has nothing to roll back to"), "{error}");
    let error = f.fails_in(&servers, &["launch", "./mine", "--account", "a"]);
    assert!(error.contains(&format!("{shown} is a server")), "{error}");

    // A folder without one.
    let error = f.fails_in(&f.0, &["launch", "./servers"]);
    assert!(error.contains("has no instance"), "{error}");
}
