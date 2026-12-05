// SPDX-License-Identifier: GPL-2.0-or-later
//! The `sunset` command, with folders of its own. Nothing here needs a network.

use std::fs;
use std::path::PathBuf;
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
        Command::new(env!("CARGO_BIN_EXE_sunset"))
            .args(args)
            .env("SUNSET_DATA_DIR", self.0.join("data"))
            .env("SUNSET_CONFIG_DIR", self.0.join("config"))
            // Nor Prism's: every place it is looked for is in here.
            .env("PRISMLAUNCHER_DATA_DIR", self.0.join("prism"))
            .env("HOME", self.0.join("home"))
            .env("XDG_DATA_HOME", self.0.join("home/data"))
            .env("APPDATA", self.0.join("home/appdata"))
            .output()
            .unwrap()
    }

    /// stdout, if it succeeded.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// stderr, if it failed.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.run(args);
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
fn unknown_instances_are_errors() {
    let f = Folders::new();
    assert!(f.fails(&["launch", "nope"]).contains("there is no instance nope"));
    assert!(f.fails(&["add", "nope", "sodium"]).contains("there is no instance nope"));
    assert!(f.fails(&["update", "nope"]).contains("nope"));
    // Not an id at all.
    assert!(f.fails(&["launch", "a/b"]).contains("invalid value"));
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
