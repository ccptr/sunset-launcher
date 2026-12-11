// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::path::PathBuf;
use std::sync::Barrier;

use sunset_instance::*;
use sunset_store::Store;
use sunset_types::*;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("sunset-instance-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn open(&self) -> Instances {
        Instances::open(&self.0).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn store(dir: &Dir) -> Store {
    Store::open(&dir.0).unwrap()
}

fn spec(name: &str) -> Spec {
    toml::from_str(&format!(
        "format = 1\nname = {name:?}\n[game]\npolicy = \"latest-release\"\n\
         [[mod]]\nsource = \"modrinth\"\nproject = \"sodium\"\n"
    ))
    .unwrap()
}

fn lock(version: &str) -> Lock {
    Lock::new(LockedGame { version: version.into(), data_version: Some(1), held: false })
}

fn installed(i: &Instance) -> String {
    i.lock().unwrap().unwrap().game.version.to_string()
}

fn ids(instances: &Instances) -> Vec<String> {
    instances.list().unwrap().iter().map(|i| i.id().to_string()).collect()
}

#[test]
fn creating_and_finding() {
    let dir = Dir::new("create");
    let all = dir.open();
    assert!(ids(&all).is_empty());
    let first = all.create(&spec("Vanilla+")).unwrap();
    let second = all.create(&spec("Vanilla!")).unwrap();
    assert_eq!((first.id().name().unwrap(), second.id().name().unwrap()), ("vanilla", "vanilla-2"));
    assert_eq!(ids(&all), ["vanilla", "vanilla-2"]);
    assert_eq!(first.spec().unwrap(), spec("Vanilla+"));
    assert!(first.game().is_dir());
    assert_eq!(first.lock().unwrap(), None);
    assert_eq!(all.get(second.id()).unwrap().spec().unwrap().name, "Vanilla!");
    let e = all.get(&"nope".parse().unwrap()).unwrap_err();
    assert!(matches!(e, Error::Missing(_)), "{e}");
    let left: Vec<_> = fs::read_dir(dir.0.join("instances")).unwrap().collect();
    assert_eq!(left.len(), 2, "{left:?}");
}

#[test]
fn what_isnt_an_instance_is_not_listed_or_replaced() {
    let dir = Dir::new("others");
    let all = dir.open();
    let folder = dir.0.join("instances");
    fs::create_dir(folder.join("empty")).unwrap();
    fs::write(folder.join("file"), "").unwrap();
    fs::create_dir(folder.join(".hidden")).unwrap();
    fs::write(folder.join(".hidden/instance.toml"), "").unwrap();
    // Broken ones are listed, or they'd seem to have disappeared.
    fs::create_dir(folder.join("My Copy")).unwrap();
    fs::write(folder.join("My Copy/instance.toml"), "nonsense").unwrap();
    assert_eq!(ids(&all), ["My Copy"]);
    assert!(all.list().unwrap()[0].spec().is_err());
    assert_eq!(all.create(&spec("Empty")).unwrap().id().name().unwrap(), "empty-2");
    assert_eq!(all.create(&spec("File")).unwrap().id().name().unwrap(), "file-2");
}

#[test]
fn creating_at_the_same_time() {
    let dir = Dir::new("race");
    let all = dir.open();
    let barrier = Barrier::new(8);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                barrier.wait();
                all.create(&spec("Same")).unwrap();
            });
        }
    });
    assert_eq!(all.list().unwrap().len(), 8);
}

#[test]
fn nonsense_is_not_created() {
    let dir = Dir::new("nonsense");
    let mut bad = spec("Bad");
    bad.game.policy = GamePolicy::FollowPack;
    let e = dir.open().create(&bad).unwrap_err();
    assert!(e.to_string().contains("needs a [pack]"), "{e}");
    assert_eq!(fs::read_dir(dir.0.join("instances")).unwrap().count(), 0);
}

#[test]
fn one_claim_at_a_time() {
    let dir = Dir::new("claim");
    let all = dir.open();
    let (i, other) = (all.create(&spec("A")).unwrap(), all.create(&spec("B")).unwrap());
    let claim = i.claim(&store(&dir)).unwrap();
    assert!(matches!(i.claim(&store(&dir)).unwrap_err(), Error::Busy(_)));
    other.claim(&store(&dir)).unwrap();
    // Reading needs no claim.
    claim.commit(&store(&dir), lock("26.1")).unwrap();
    assert_eq!(installed(&i), "26.1");
    drop(claim);
    i.claim(&store(&dir)).unwrap();
    fs::remove_dir_all(i.folder()).unwrap();
    assert!(matches!(i.claim(&store(&dir)).unwrap_err(), Error::Missing(_)));
}

#[test]
fn committing() {
    let dir = Dir::new("commit");
    let i = dir.open().create(&spec("A")).unwrap();
    let claim = i.claim(&store(&dir)).unwrap();
    claim.commit(&store(&dir), lock("26.1")).unwrap();
    assert!(i.previous().unwrap().is_none());
    let written = i.lock().unwrap().unwrap();
    assert!(written.resolved_at.is_some());
    assert!(written.same_as(&lock("26.1")));
    claim.commit(&store(&dir), lock("26.2")).unwrap();
    assert_eq!(installed(&i), "26.2");
    assert_eq!(i.previous().unwrap(), Some(written));
    let names: Vec<_> = fs::read_dir(i.folder())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("journal") || n.contains("part"))
        .collect();
    assert!(names.is_empty(), "{names:?}");
}

#[test]
fn rolling_back_and_resuming() {
    let dir = Dir::new("rollback");
    let i = dir.open().create(&spec("A")).unwrap();
    let claim = i.claim(&store(&dir)).unwrap();
    let toml = fs::read_to_string(i.folder().join("instance.toml")).unwrap();
    assert!(!claim.resume(&store(&dir)).unwrap());
    assert!(matches!(claim.rollback(&store(&dir)).unwrap_err(), Error::NothingToRollBackTo(_)));
    claim.commit(&store(&dir), lock("26.1")).unwrap();
    assert!(matches!(claim.rollback(&store(&dir)).unwrap_err(), Error::NothingToRollBackTo(_)));
    claim.commit(&store(&dir), lock("26.2")).unwrap();

    let (back, _) = claim.rollback(&store(&dir)).unwrap();
    assert!(back.game.held);
    assert_eq!(i.lock().unwrap(), Some(back));
    // And forward again, still held until it's resumed.
    let (forward, _) = claim.rollback(&store(&dir)).unwrap();
    assert_eq!(forward.game.version, "26.2".into());
    assert!(forward.game.held);
    assert!(claim.resume(&store(&dir)).unwrap());
    assert!(!i.lock().unwrap().unwrap().game.held);
    assert_eq!(installed(&i), "26.2");
    assert!(!claim.resume(&store(&dir)).unwrap());
    assert_eq!(fs::read_to_string(i.folder().join("instance.toml")).unwrap(), toml);
}

#[test]
fn editing_keeps_comments() {
    let dir = Dir::new("edit");
    let i = dir.open().create(&spec("A")).unwrap();
    let path = i.folder().join("instance.toml");
    let text = fs::read_to_string(&path).unwrap() + "\n# mine\n";
    fs::write(&path, &text).unwrap();
    let claim = i.claim(&store(&dir)).unwrap();
    claim.edit(|_| {}).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    let spec = claim.edit(|s| s.mods[0].enabled = false).unwrap();
    assert_eq!(i.spec().unwrap(), spec);
    assert!(!spec.mods[0].enabled);
    assert!(fs::read_to_string(&path).unwrap().ends_with("# mine\n"));

    let before = fs::read_to_string(&path).unwrap();
    let e = claim.edit(|s| s.game.policy = GamePolicy::Exact).unwrap_err();
    assert!(matches!(e, Error::Invalid(_)), "{e}");
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn newer_formats_are_left_alone() {
    let dir = Dir::new("newer");
    let i = dir.open().create(&spec("A")).unwrap();
    for (file, read) in [
        ("instance.toml", (|i| i.spec().map(drop)) as fn(&Instance) -> Result<(), Error>),
        ("instance.lock", |i| i.lock().map(drop)),
        ("instance.lock.prev", |i| i.previous().map(drop)),
        ("instance.journal", |i| i.lock().map(drop)),
    ] {
        // With something in it that this version doesn't know.
        fs::write(i.folder().join(file), "format = 2\nnew = true\n").unwrap();
        let e = read(&i).unwrap_err();
        assert!(matches!(e, Error::Newer { format: 2, .. }), "{file}: {e}");
    }
    assert!(matches!(i.claim(&store(&dir)).unwrap_err(), Error::Newer { .. }));
}

#[test]
fn damaged_files_say_which() {
    let dir = Dir::new("damaged");
    let i = dir.open().create(&spec("A")).unwrap();
    fs::write(i.folder().join("instance.lock"), "format = 1\n[game").unwrap();
    let e = i.lock().unwrap_err().to_string();
    assert!(e.contains("instance.lock") && e.contains("TOML"), "{e}");
}

fn server(name: &str) -> Spec {
    let mut spec = spec(name);
    spec.game.side = Side::Server;
    spec
}

#[test]
fn a_portable_instance_keeps_its_files_in_sunset() {
    let dir = Dir::new("portable");
    let all = dir.open();
    let folder = dir.0.join("servers/mine");
    let i = all.create_in(&folder, &server("Mine"), &[("eula.txt", "eula=true\n")]).unwrap();
    assert!(i.is_portable());
    let folder = InstanceId::portable(&folder).unwrap().folder().unwrap().to_owned();
    assert_eq!((i.folder(), i.game()), (folder.as_path(), folder.clone()));
    assert_eq!(i.own(), folder.join(OURS));
    assert_eq!(i.id().folder(), Some(folder.as_path()));
    assert_eq!(i.id().to_string(), "mine");
    assert_eq!(fs::read_to_string(folder.join("eula.txt")).unwrap(), "eula=true\n");
    assert!(folder.join("sunset/instance.toml").is_file());
    // Not one of the data folder's.
    assert!(ids(&all).is_empty());

    let id = InstanceId::portable(&dir.0.join("servers/../servers/mine")).unwrap();
    let got = all.get(&id).unwrap();
    assert_eq!(got.spec().unwrap(), server("Mine"));
    let claim = got.claim(&store(&dir)).unwrap();
    claim.commit(&store(&dir), lock("26.1")).unwrap();
    assert!(folder.join("sunset/instance.lock").is_file());
    assert!(!folder.join("instance.lock").exists());
    drop(claim);

    // Found from inside it, but not from beside it.
    fs::create_dir_all(folder.join("world/region")).unwrap();
    let around = all.portable_around(&folder.join("world/region")).unwrap().unwrap();
    assert_eq!(around.id(), &id);
    assert_eq!(installed(&around), "26.1");
    assert!(all.portable_around(&dir.0.join("servers")).unwrap().is_none());

    let other = InstanceId::portable(&dir.0.join("servers")).unwrap();
    let e = all.get(&other).unwrap_err();
    assert!(matches!(e, Error::Missing(_)), "{e}");
    assert!(e.to_string().contains("sunset/instance.toml"), "{e}");
}

#[test]
fn a_portable_instance_can_be_made_where_a_server_ran() {
    let dir = Dir::new("taken-over");
    let all = dir.open();
    let folder = dir.0.join("old");
    fs::create_dir_all(folder.join("world")).unwrap();
    fs::write(folder.join("world/level.dat"), "level").unwrap();
    fs::write(folder.join("eula.txt"), "eula=false\n").unwrap();
    let i = all.create_in(&folder, &server("Old"), &[("eula.txt", "eula=true\n")]).unwrap();
    assert_eq!(fs::read_to_string(folder.join("eula.txt")).unwrap(), "eula=true\n");
    assert_eq!(fs::read_to_string(folder.join("world/level.dat")).unwrap(), "level");
    assert_eq!(i.worlds().unwrap().len(), 1);
    let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 3, "nothing unfinished is left: {names:?}");

    // Not twice, and not over a sunset/ of the user's.
    let e = all.create_in(&folder, &server("Again"), &[]).unwrap_err();
    assert!(matches!(e, Error::Exists(_)), "{e}");
    let theirs = dir.0.join("theirs");
    fs::create_dir_all(theirs.join("sunset")).unwrap();
    let e = all.create_in(&theirs, &server("Theirs"), &[("eula.txt", "")]).unwrap_err();
    assert!(matches!(e, Error::Ours(_)), "{e}");
    assert!(!theirs.join("eula.txt").exists());
    assert_eq!(fs::read_dir(theirs.join("sunset")).unwrap().count(), 0);
}

#[test]
fn a_portable_servers_backups_stay_with_it() {
    let dir = Dir::new("portable-backups");
    let folder = dir.0.join("server");
    let i = dir.open().create_in(&folder, &server("S"), &[]).unwrap();
    fs::create_dir_all(folder.join("world")).unwrap();
    fs::write(folder.join("world/level.dat"), "level").unwrap();
    let claim = i.claim(&store(&dir)).unwrap();
    let made = claim.back_up(|_| false).unwrap();
    assert_eq!(made.len(), 1);
    assert!(made[0].path.starts_with(i.folder().join("sunset/backups/world")));
    assert!(!dir.0.join("backups").exists());

    // The launcher's folder isn't a world.
    fs::write(folder.join("server.properties"), "level-name=SUNSET\n").unwrap();
    let e = i.worlds().unwrap_err();
    assert!(matches!(e, Error::LevelNameOurs(_)), "{e}");
}
