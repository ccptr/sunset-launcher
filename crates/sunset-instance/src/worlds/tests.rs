// SPDX-License-Identifier: GPL-2.0-or-later
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};

use sunset_store::Store;

use super::*;
use crate::nbt::tests::level_dat;
use crate::{Claim, Instances};

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Test {
    dir: Dir,
    store: Store,
    pub instance: Instance,
}

impl Test {
    pub fn new(name: &str) -> Self {
        Self::on(name, "client")
    }

    pub fn server(name: &str) -> Self {
        Self::on(name, "server")
    }

    fn on(name: &str, side: &str) -> Self {
        let name = format!("sunset-worlds-{name}-{}", std::process::id());
        let dir = Dir(std::env::temp_dir().join(name));
        let _ = fs::remove_dir_all(&dir.0);
        fs::create_dir_all(&dir.0).unwrap();
        let spec = format!(
            "format = 1\nname = \"T\"\n[game]\nside = \"{side}\"\npolicy = \"latest-release\""
        );
        let spec = toml::from_str(&spec);
        let store = Store::open(&dir.0).unwrap();
        let instance = Instances::open(&dir.0).unwrap().create(&spec.unwrap()).unwrap();
        Self { dir, store, instance }
    }

    pub fn claim(&self) -> Claim {
        self.instance.claim(&self.store).unwrap()
    }

    pub fn try_claim(&self) -> Result<Claim, Error> {
        self.instance.claim(&self.store)
    }

    /// Somewhere that isn't in the instance.
    pub fn outside(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    /// In `saves/`, or on a server in `game/`.
    pub fn path(&self, path: &str) -> PathBuf {
        self.instance.worlds_folder().unwrap().join(path)
    }

    pub fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    pub fn world(&self, name: &str, version: i32) {
        self.put(&format!("{name}/level.dat"), level_dat(version));
        self.put(&format!("{name}/region/r.0.0.mca"), format!("{name} in {version}"));
        self.put(&format!("{name}/{SESSION_LOCK}"), "☃");
    }

    /// The worlds there are, and their versions.
    pub fn worlds(&self) -> Vec<(String, Option<i32>)> {
        let worlds = self.instance.worlds().unwrap().into_iter();
        worlds.map(|w| (w.name.into_string().unwrap(), w.data_version)).collect()
    }

    pub fn back_up(&self) -> Vec<Backup> {
        self.claim().back_up(|_| false).unwrap()
    }

    pub fn open(&self, world: &str) -> Game {
        Game::new(&self.path(world))
    }

    /// Everything in a folder, and what is in it.
    pub fn files(folder: &Path) -> Vec<(String, Option<Vec<u8>>)> {
        fn walk(root: &Path, folder: &Path, found: &mut Vec<(String, Option<Vec<u8>>)>) {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                let name = name.replace(std::path::MAIN_SEPARATOR, "/");
                match path.is_dir() {
                    true => {
                        found.push((name, None));
                        walk(root, &path, found);
                    }
                    false => found.push((name, Some(fs::read(&path).unwrap()))),
                }
            }
        }
        let mut found = Vec::new();
        walk(folder, folder, &mut found);
        found.sort();
        found
    }
}

/// Another process that has a world open.
pub struct Game(Child, BufReader<ChildStdout>);

impl Game {
    fn new(world: &Path) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "worlds::tests::game", "--nocapture"])
            .env("SUNSET_TEST_WORLD", world)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        assert!(out.by_ref().lines().map_while(Result::ok).any(|l| l.contains("it's open")));
        Self(child, out)
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.1.read_to_end(&mut Vec::new());
        self.0.wait().unwrap();
    }
}

#[test]
#[ignore = "what other tests run as the game"]
fn game() {
    let Some(world) = std::env::var_os("SUNSET_TEST_WORLD") else { return };
    let path = Path::new(&world).join(SESSION_LOCK);
    let file = File::options().write(true).open(path).unwrap();
    // As Java does, whatever it is that we do.
    #[cfg(unix)]
    rustix::fs::fcntl_lock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    #[cfg(not(unix))]
    file.try_lock().unwrap();
    println!("it's open");
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}

#[test]
fn worlds_are_found() {
    let t = Test::new("found");
    assert_eq!(t.worlds(), []);
    t.world("New World", 4671);
    t.put("old/level.dat_old", level_dat(3));
    t.put("half/level.dat", &level_dat(5)[..20]);
    t.put("half/level.dat_old", level_dat(4));
    t.put("broken/level.dat", "nonsense");
    fs::create_dir_all(t.path("odd/level.dat")).unwrap();
    t.put("file", "");
    t.put(".sunset-1-1-1.part/level.dat", level_dat(1));
    t.put(".sunset-1-1-1.old/level.dat", level_dat(1));
    let found = t.worlds();
    let found: Vec<_> = found.iter().map(|(n, v)| (&**n, *v)).collect();
    let all = [
        ("New World", Some(4671)),
        ("broken", None),
        ("half", Some(4)),
        ("odd", None),
        ("old", Some(3)),
    ];
    assert_eq!(found, all);
}

#[test]
fn the_guard_warns_about_newer_and_unknown_worlds() {
    let t = Test::new("guard");
    t.world("a", 10);
    t.world("b", 10);
    t.world("same", 20);
    t.back_up();
    t.world("a", 20);
    let twenty = t.back_up();
    t.world("a", 30);
    t.back_up();
    t.world("a", 40);
    t.world("new", 40);
    t.put("b/level.dat", "nonsense");
    let of = |game| -> Vec<_> {
        let found = t.instance.unsafe_worlds(game).unwrap().into_iter();
        found
            .map(|u| {
                let version = u.backup.as_ref().and_then(Backup::data_version);
                (u.world.name.into_string().unwrap(), version)
            })
            .collect()
    };
    let s = |name: &str, version| (name.to_owned(), version);
    assert_eq!(of(40), [s("b", Some(10))]);
    assert_eq!(of(39), [s("a", Some(30)), s("b", Some(10)), s("new", None)]);
    assert_eq!(of(25), [s("a", Some(20)), s("b", Some(10)), s("new", None)]);
    assert_eq!(of(5), [s("a", None), s("b", None), s("new", None), s("same", None)]);
    let found = t.instance.unsafe_worlds(25).unwrap();
    assert_eq!(found[0].backup.as_ref(), twenty.iter().find(|b| b.world == "a"));
}

#[test]
fn open_worlds_cant_be_held() {
    let t = Test::new("open");
    t.world("a", 1);
    let game = t.open("a");
    assert!(Hold::new(&t.path("a")).unwrap().is_none());
    drop(game);
    assert!(Hold::new(&t.path("a")).unwrap().is_some());
    // No game has opened this one.
    fs::create_dir(t.path("b")).unwrap();
    assert!(Hold::new(&t.path("b")).unwrap().is_some());
    assert!(!t.path("b").join(SESSION_LOCK).exists());
}

#[cfg(unix)]
#[test]
fn linked_worlds_are_worlds() {
    let t = Test::new("linked");
    t.world("a", 7);
    fs::rename(t.path("a"), t.outside("elsewhere")).unwrap();
    std::os::unix::fs::symlink(t.outside("elsewhere"), t.path("link")).unwrap();
    std::os::unix::fs::symlink(t.outside("nowhere"), t.path("dangling")).unwrap();
    assert_eq!(t.worlds(), [("link".to_owned(), Some(7))]);
}

#[test]
fn a_servers_world_is_the_one_it_opens() {
    let t = Test::server("server");
    assert_eq!(t.worlds(), []);
    t.world("world", 5);
    t.world("other", 6);
    t.put("config/level.dat", level_dat(7));
    assert_eq!(t.worlds(), [("world".to_owned(), Some(5))]);
    let properties = |text: &str| t.put(SERVER_PROPERTIES, text);
    properties("#Minecraft server properties\nlevel-name=other\nmotd=hi\n");
    assert_eq!(t.worlds(), [("other".to_owned(), Some(6))]);
    properties("level-name=none yet\n");
    assert_eq!(t.worlds(), []);
    properties("level-seed=1\n");
    assert_eq!(t.worlds(), [("world".to_owned(), Some(5))]);
    // As written in the file, and as read.
    let elsewhere =
        [("worlds/a", "worlds/a"), ("../a", "../a"), ("..", ".."), ("", ""), (r"C\:\\a", r"C:\a")];
    for (written, read) in elsewhere {
        properties(&format!("level-name={written}\n"));
        let error = t.instance.worlds().unwrap_err();
        assert!(matches!(&error, Error::LevelName(n) if n == read), "{error}");
    }
}

#[test]
fn a_servers_world_is_backed_up_and_guarded() {
    let t = Test::server("server-backup");
    t.world("world", 10);
    let backups = t.back_up();
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0].world, "world");
    assert_eq!(backups[0].data_version(), Some(10));
    t.world("world", 20);
    let found = t.instance.unsafe_worlds(15).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].backup.as_ref(), backups.first());
    let restored = t.claim().restore(&backups[0], crate::Current::BackUp).unwrap();
    assert_eq!(restored.folder, t.path("world"));
    assert_eq!(t.worlds(), [("world".to_owned(), Some(10))]);
    assert!(restored.backup.is_some_and(|b| b.data_version() == Some(20)));
}
