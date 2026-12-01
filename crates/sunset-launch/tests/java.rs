// SPDX-License-Identifier: GPL-2.0-or-later
mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use serde_json::{Value, json};
use sunset_launch::*;
use sunset_mojang::{JavaError, JavaVersion};

const COMPONENT: &str = "java-runtime-x";

fn wanted(component: &str) -> JavaVersion {
    JavaVersion { component: component.parse().unwrap(), major_version: 25 }
}

struct Mojang {
    dir: Dir,
    server: Server,
}

impl Mojang {
    fn new() -> Self {
        Self { dir: Dir::new(), server: Server::new() }
    }

    fn file(&self, path: &str, contents: &str, executable: bool) -> Value {
        let raw = self.server.file(path, contents.as_bytes());
        json!({ "type": "file", "executable": executable, "downloads": { "raw": raw } })
    }

    fn usual(&self) -> Value {
        json!({
            "bin": { "type": "directory" },
            "conf/empty": { "type": "directory" },
            "bin/java": self.file("/java", "run", true),
            "lib/modules": self.file("/modules", "modules", false),
        })
    }

    fn java(&self, files: &Value) -> Java {
        let manifest = json!({ "files": files }).to_string();
        let manifest = self.server.file("/manifest.json", manifest.as_bytes());
        let build = json!({ "version": { "name": "25" }, "manifest": manifest });
        let index = json!({ "linux": { COMPONENT: [build] } });
        let folder = self.dir.0.join("java");
        Java::Mojang { folder, index: serde_json::from_value(index).unwrap() }
    }

    /// The `java`, or why there is none, and what was asked for.
    fn install(&self, files: &Value) -> (Result<PathBuf, LaunchError>, Vec<String>) {
        let java = self.java(files);
        let (result, _) = prepare(|ctx| java.prepare(ctx, &LINUX, &wanted(COMPONENT)));
        (result, self.server.asked())
    }
}

#[test]
fn installs_it_once() {
    let mojang = Mojang::new();
    let files = mojang.usual();
    let (java, asked) = mojang.install(&files);
    let java = java.unwrap();
    assert_eq!(asked, ["/java", "/manifest.json", "/modules"]);
    let folder = java.parent().unwrap().parent().unwrap();
    assert_eq!(java, folder.join("bin/java"));
    assert_eq!(fs::read_to_string(folder.join("lib/modules")).unwrap(), "modules");
    assert!(folder.join("conf/empty").is_dir());

    let (again, asked) = mojang.install(&files);
    assert_eq!((again.unwrap(), asked), (java, vec![]), "works without a network");
}

#[test]
fn completes_what_is_only_partly_there() {
    let mojang = Mojang::new();
    let files = mojang.usual();
    let java = mojang.install(&files).0.unwrap();
    let folder = java.parent().unwrap().parent().unwrap();
    fs::write(folder.join("lib/modules"), "mod").unwrap();
    fs::remove_dir(folder.join("conf/empty")).unwrap();
    let (again, asked) = mojang.install(&files);
    assert_eq!((again.unwrap().as_path(), &asked[..]), (&*java, &["/modules".to_owned()][..]));
    assert_eq!(fs::read_to_string(folder.join("lib/modules")).unwrap(), "modules");
    assert!(folder.join("conf/empty").is_dir());
}

#[test]
fn a_new_build_leaves_the_old_one() {
    let mojang = Mojang::new();
    let old = mojang.install(&mojang.usual()).0.unwrap();
    let mut files = mojang.usual();
    files["bin/java"] = mojang.file("/java", "run faster", true);
    let new = mojang.install(&files).0.unwrap();
    assert_ne!(old, new);
    assert_eq!(fs::read_to_string(old).unwrap(), "run");
    assert_eq!(fs::read_to_string(new).unwrap(), "run faster");
}

#[cfg(unix)]
#[test]
fn executables_and_links() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o111;
    let mojang = Mojang::new();
    let mut files = mojang.usual();
    files["legal/a"] = json!({ "type": "link", "target": "../lib/modules" });
    let java = mojang.install(&files).0.unwrap();
    let folder = java.parent().unwrap().parent().unwrap();
    let (link, modules) = (folder.join("legal/a"), folder.join("lib/modules"));
    let check = || {
        assert_eq!((mode(&java), mode(&modules)), (0o111, 0));
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("../lib/modules"));
        assert_eq!(fs::read_to_string(&link).unwrap(), "modules");
        assert_eq!(fs::read_dir(folder.join("legal")).unwrap().count(), 1, "nothing left over");
    };
    check();
    fs::set_permissions(&java, fs::Permissions::from_mode(0o600)).unwrap();
    for target in ["elsewhere", ""] {
        fs::remove_file(&link).unwrap();
        match target {
            "" => fs::write(&link, "a file").unwrap(),
            target => std::os::unix::fs::symlink(target, &link).unwrap(),
        }
        assert_eq!(mojang.install(&files).1, Vec::<String>::new());
        check();
    }
}

#[test]
fn when_there_is_none() {
    let mojang = Mojang::new();
    let other = wanted("java-runtime-y");
    let java = mojang.java(&mojang.usual());
    let error = prepare(|ctx| java.prepare(ctx, &LINUX, &other)).0.unwrap_err();
    assert!(matches!(&error, LaunchError::NoJava { component } if component == "java-runtime-y"));
    // Without a `java` in it, it's none either.
    let files = json!({ "lib/modules": mojang.file("/modules", "modules", false) });
    assert!(matches!(mojang.install(&files).0, Err(LaunchError::NoJava { .. })));
}

#[test]
fn one_that_would_write_elsewhere() {
    let mojang = Mojang::new();
    let mut files = mojang.usual();
    files["a"] = json!({ "type": "link", "target": "../../x" });
    let (result, asked) = mojang.install(&files);
    assert!(matches!(result, Err(LaunchError::JavaFiles(JavaError::Link { .. }))));
    assert_eq!(asked, ["/manifest.json"]);
}

#[test]
fn the_users_own() {
    let dir = Dir::new();
    let path = dir.0.join("java");
    let java = Java::Own(path.clone());
    let run = || prepare(|ctx| java.prepare(ctx, &LINUX, &wanted(COMPONENT))).0;
    assert!(matches!(run(), Err(LaunchError::OwnJava { .. })));
    fs::write(&path, "").unwrap();
    assert_eq!(run().unwrap(), path);
}

#[test]
fn the_users_own_is_new_enough() {
    let dir = Dir::new();
    let put = |path: &str, text: &str| {
        let path = dir.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    };
    let run = |java: &PathBuf| {
        let java = Java::Own(java.clone());
        prepare(|ctx| java.prepare(ctx, &LINUX, &wanted(COMPONENT))).0
    };
    let refused = |java: &PathBuf, version: u32| {
        let result = run(java);
        let old = matches!(&result, Err(LaunchError::OldJava { path, found, needed: 25 })
            if path == java && *found == version);
        assert!(old, "{result:?}");
    };
    let java = put("a/bin/java", "");
    assert_eq!(run(&java).unwrap(), java, "it doesn't say");
    for (version, new) in [("25.0.1", true), ("27", true), ("21.0.7", false)] {
        put("a/release", &format!("JAVA_VERSION=\"{version}\"\n"));
        match new {
            true => assert_eq!(run(&java).unwrap(), java, "{version}"),
            false => refused(&java, 21),
        }
    }
    #[cfg(unix)]
    {
        let link = dir.0.join("java");
        std::os::unix::fs::symlink("a/bin/java", &link).unwrap();
        refused(&link, 21);
    }
    // Java 8's JDK.
    let java = put("b/jre/bin/java", "");
    put("b/release", "JAVA_VERSION=\"1.8.0_202\"\n");
    refused(&java, 8);
    // In any other folder, the one further out is something else's.
    let java = put("c/other/bin/java", "");
    put("c/release", "JAVA_VERSION=\"1.8.0_202\"\n");
    assert_eq!(run(&java).unwrap(), java);
}
