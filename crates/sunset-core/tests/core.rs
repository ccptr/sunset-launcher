// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::path::{Path, PathBuf, absolute};
use std::sync::atomic::{AtomicUsize, Ordering};

use sunset_core::*;
use sunset_net::Client;
use sunset_types::{AtLaunch, ByteSize, JavaSpec, Spec};

/// A folder of its own, removed afterwards.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-core-{}-{count}", std::process::id());
        let path = absolute(Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)).unwrap();
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn dirs(&self) -> Dirs {
        Dirs { data: self.0.join("data"), config: self.0.join("config"), downloads: None }
    }

    fn write_settings(&self, text: &str) {
        fs::create_dir_all(self.0.join("config")).unwrap();
        fs::write(self.dirs().settings(), text).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn spec(text: &str) -> Spec {
    let head = "format = 1\nname = \"Test\"\n[game]\npolicy = \"latest-release\"\n";
    toml::from_str(&format!("{head}{text}")).unwrap()
}

#[test]
fn opening_makes_the_data_folder() {
    let dir = Dir::new();
    let launcher = Launcher::open(dir.dirs(), Client::default()).unwrap();
    assert_eq!(launcher.settings(), &Settings::default());
    assert!(dir.0.join("data/instances").is_dir());
    assert!(dir.0.join("data/store").is_dir());
    // Settings are only read.
    assert!(!dir.0.join("config").exists());
    let instance = launcher.instances().create(&spec("")).unwrap();
    assert_eq!(launcher.instances().list().unwrap()[0].id(), instance.id());
}

#[test]
fn an_instance_overrides_settings() {
    let dir = Dir::new();
    dir.write_settings(
        "[java]\nmemory = \"6 GiB\"\narguments = [\"-Xss2M\"]\n\
         [updates]\nat-launch = \"before\"\n[backups]\nkeep = 3\n",
    );
    let launcher = Launcher::open(dir.dirs(), Client::default()).unwrap();
    let settings = launcher.settings();

    let plain = spec("");
    let java = JavaSpec {
        path: None,
        memory: Some("6 GiB".parse().unwrap()),
        arguments: Some(vec!["-Xss2M".into()]),
    };
    assert_eq!(settings.java(&plain), java);
    assert_eq!(settings.at_launch(&plain), AtLaunch::Before);
    assert_eq!(settings.backups(&plain), Backups { keep: 3, size_budget: None });

    let own = spec(
        "[java]\npath = \"/opt/java\"\nmemory = \"2 GiB\"\n\
         [updates]\nat-launch = \"after\"\n[backups]\nsize-budget = \"1 GiB\"\n",
    );
    let java = JavaSpec {
        path: Some("/opt/java".into()),
        memory: Some("2 GiB".parse().unwrap()),
        arguments: Some(vec!["-Xss2M".into()]),
    };
    assert_eq!(settings.java(&own), java);
    assert_eq!(settings.at_launch(&own), AtLaunch::After);
    let budget: ByteSize = "1 GiB".parse().unwrap();
    assert_eq!(settings.backups(&own), Backups { keep: 3, size_budget: Some(budget) });
}

#[test]
fn defaults() {
    let settings = Settings::default();
    let plain = spec("");
    assert_eq!(settings.java(&plain), JavaSpec::default());
    assert_eq!(settings.at_launch(&plain), AtLaunch::Ask);
    assert_eq!(settings.backups(&plain), Backups { keep: 5, size_budget: None });
}

#[test]
fn bad_settings_are_refused() {
    for text in ["[java]\nmemory = \"100 MiB\"\n", "[jav]\n", "[java]\nmemory = 4\n"] {
        let dir = Dir::new();
        dir.write_settings(text);
        let error = Launcher::open(dir.dirs(), Client::default()).err().unwrap();
        assert!(matches!(error, CoreError::Settings { .. }), "{text}: {error}");
        assert!(!dir.0.join("data").exists(), "{text}");
    }
}
