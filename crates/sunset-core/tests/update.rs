// SPDX-License-Identifier: GPL-2.0-or-later
//! Updates, with versions and files that are made up.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use jiff::Timestamp;
use sha2::{Digest, Sha512};
use sunset_core::*;
use sunset_instance::{Instance, InstanceId};
use sunset_loader::{FabricVersions, LoaderError, Profile};
use sunset_modrinth::RemoteFile;
use sunset_mojang::{Entry, JavaIndex};
use sunset_net::{BatchError, Cancel, Client, Download, Error, Event as NetEvent};
use sunset_types::*;
use zip::write::{SimpleFileOptions, ZipWriter};

/// What the platforms have, which tests change between updates.
#[derive(Default)]
struct Platforms {
    games: Vec<&'static str>,
    versions: BTreeMap<ModKey, Vec<Remote>>,
    /// Versions only found by their id.
    unlisted: Vec<Remote>,
    files: HashMap<String, Vec<u8>>,
    offline: bool,
    /// Asking about it fails.
    failing: Option<ModKey>,
}

#[derive(Default)]
struct Fake {
    now: Mutex<Platforms>,
    downloads: AtomicUsize,
    /// Projects being asked about now, and the most at once.
    asking: AtomicUsize,
    most: AtomicUsize,
}

impl Fake {
    fn now(&self) -> std::sync::MutexGuard<'_, Platforms> {
        self.now.lock().unwrap()
    }

    fn offline(&self) -> Result<(), Error> {
        match self.now().offline {
            true => Err(Error::Status { url: "made up".into(), code: 503, message: String::new() }),
            false => Ok(()),
        }
    }
}

impl Sources for Fake {
    fn game_versions(&self) -> Result<Vec<GameVersion>, Error> {
        self.offline()?;
        let games = self.now().games.clone();
        Ok(games
            .into_iter()
            .map(|id| GameVersion {
                id: id.into(),
                kind: VersionKind::Release,
                april_fools: false,
                data_version: None,
                fabric_id: None,
            })
            .collect())
    }

    fn fabric(&self) -> Result<FabricVersions, Error> {
        self.offline()?;
        let loader = LoaderVersion { version: "0.19.0".into(), stable: true };
        let games = self.now().games.iter().map(|&g| g.into()).collect::<BTreeSet<_>>();
        Ok(FabricVersions::new(vec![loader], games))
    }

    fn game(&self, _: &GameVersionId) -> Result<Option<Entry>, Error> {
        unreachable!("updates don't launch")
    }

    fn java(&self) -> Result<JavaIndex, Error> {
        unreachable!("updates don't launch")
    }

    fn fabric_profile(&self, _: &GameVersionId, _: &str) -> Result<Option<Profile>, LoaderError> {
        unreachable!("updates don't launch")
    }

    fn versions(&self, key: &ModKey, _: Option<Loader>) -> Result<Option<Vec<Remote>>, Error> {
        self.offline()?;
        let asking = self.asking.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(asking, Ordering::SeqCst);
        // Long enough for the others to start.
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.asking.fetch_sub(1, Ordering::SeqCst);
        let now = self.now();
        if now.failing.as_ref() == Some(key) {
            return Err(Error::Status { url: key.to_string(), code: 500, message: String::new() });
        }
        Ok(now.versions.get(key).cloned())
    }

    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error> {
        self.offline()?;
        let now = self.now();
        let all = now.versions.values().flatten().chain(&now.unlisted);
        Ok(all.filter(|r| ids.contains(&r.version.id)).cloned().collect())
    }

    fn download(
        &self,
        downloads: &[Download],
        cancel: &Cancel,
        on_event: &mut dyn FnMut(NetEvent),
    ) -> Result<(), BatchError> {
        for (index, download) in downloads.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(BatchError { index: None, error: Error::Cancelled });
            }
            let url = &download.urls[0];
            let Some(bytes) = self.now().files.get(url).cloned() else {
                let error = Error::Status { url: url.clone(), code: 404, message: String::new() };
                return Err(BatchError { index: Some(index), error });
            };
            fs::create_dir_all(download.to.parent().unwrap()).unwrap();
            fs::write(&download.to, bytes).unwrap();
            self.downloads.fetch_add(1, Ordering::Relaxed);
            on_event(NetEvent::Finished { index });
        }
        Ok(())
    }
}

/// A Fabric mod's jar, which depends on `depends`.
fn jar(id: &str, version: &str, depends: &[&str]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("fabric.mod.json", SimpleFileOptions::default()).unwrap();
    let depends: Vec<String> = depends.iter().map(|d| format!(r#""{d}":"*""#)).collect();
    let json = format!(
        r#"{{"schemaVersion":1,"id":"{id}","version":"{version}","depends":{{{}}}}}"#,
        depends.join(",")
    );
    zip.write_all(json.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

fn key(name: &str) -> ModKey {
    ModKey::Modrinth(name.into())
}

impl Platforms {
    /// Version `n` of a mod, for `game`. It requires `requires`, on its platform
    /// and in its jar.
    fn add(&mut self, name: &str, n: u32, game: &str, requires: &[&str]) {
        let bytes = jar(name, &format!("{n}.0"), requires);
        let hash = FileHash::from_bytes(Sha512::digest(&bytes).into());
        let file_name: FileName = format!("{name}-{n}.jar").parse().unwrap();
        let url = format!("https://example.com/{file_name}");
        let version = ModVersion {
            id: format!("{name}-{n}").into(),
            number: format!("{n}.0"),
            channel: Channel::Release,
            published: Timestamp::from_second(i64::from(n)).unwrap(),
            game_versions: vec![game.into()],
            loaders: vec![Loader::Fabric],
            requires: requires.iter().map(|r| key(r)).collect(),
            sides: Sides::default(),
            file: Some(hash),
            file_name: Some(file_name.clone()),
            manual_download: false,
            jar: Jar::Unread,
        };
        let size = bytes.len() as u64;
        let file = RemoteFile { url: url.clone(), name: file_name, size, hash };
        self.versions.entry(key(name)).or_default().push(Remote { key: key(name), version, file });
        self.files.insert(url, bytes);
    }

    fn url(&self, version: &str) -> String {
        let mut all = self.versions.values().flatten();
        all.find(|r| r.version.id.as_str() == version).unwrap().file.url.clone()
    }
}

/// A launcher of its own, removed afterwards.
struct Test {
    folder: PathBuf,
    fake: Arc<Fake>,
    launcher: Launcher,
    instance: Instance,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Test {
    fn new(mods: &[&str]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-core-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        let dirs = Dirs { data: folder.join("data"), config: folder.join("config") };
        let fake = Arc::new(Fake::default());
        let launcher = Launcher::open_with(dirs, Client::default(), fake.clone()).unwrap();
        let spec = Spec {
            name: "Test".into(),
            game: GameSpec {
                runtime: "java".into(),
                policy: GamePolicy::LatestRelease,
                version: None,
                april_fools: false,
            },
            loader: Some(LoaderSpec {
                kind: Loader::Fabric,
                policy: LoaderPolicy::Latest,
                version: None,
            }),
            pack: None,
            mods: mods.iter().map(|m| ModSpec::new(key(m))).collect(),
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
            java: JavaSpec::default(),
            updates: UpdateSpec::default(),
            backups: BackupSpec::default(),
        };
        let instance = launcher.instances().create(&spec).unwrap();
        Self { folder, fake, launcher, instance }
    }

    fn id(&self) -> InstanceId {
        self.instance.id().clone()
    }

    /// Updates, answering each question with `answer`. Questions aren't among
    /// the events, which would keep them from being dropped unanswered.
    fn update_answering(
        &self,
        answer: impl Fn(&Question) + Send + Sync + 'static,
    ) -> (Result<Updated, UpdateError>, Vec<EventKind>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let job = self.launcher.update(self.id(), move |event| {
            if let EventKind::Question(question) = event.kind {
                return answer(&question);
            }
            // `Finished` comes after the result, when nobody may be listening.
            let _ = tx.lock().unwrap().send(event.kind);
        });
        let result = job.wait().unwrap();
        (result, rx.try_iter().collect())
    }

    fn update(&self) -> Result<Updated, UpdateError> {
        self.update_answering(|_| {}).0
    }

    fn changed(&self) -> Changed {
        match self.update().unwrap().outcome {
            Outcome::Changed(changed) => *changed,
            other => panic!("{other:?}"),
        }
    }

    fn lock(&self) -> Lock {
        self.instance.lock().unwrap().unwrap()
    }

    fn world(&self, name: &str) -> PathBuf {
        let world = self.instance.game().join("saves").join(name);
        fs::create_dir_all(&world).unwrap();
        fs::write(world.join("level.dat"), b"made up").unwrap();
        world
    }
}

/// Each mod's version, if it's active.
fn active(lock: &Lock) -> Vec<(String, String)> {
    let active = lock.mods.iter().filter(|m| m.status == Status::Active);
    let mut found: Vec<_> =
        active.map(|m| (m.key.to_string(), m.version_id.as_ref().unwrap().to_string())).collect();
    found.sort();
    found
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (format!("modrinth:{k}"), (*v).to_owned())).collect()
}

/// `zoom` needs `lib`, and both have a version for 26.1.
fn on_26_1() -> Test {
    let t = Test::new(&["zoom"]);
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    drop(now);
    t
}

/// Then 26.2 comes out, with versions of both.
fn bump(t: &Test) {
    let mut now = t.fake.now();
    now.games = vec!["26.2", "26.1"];
    now.add("lib", 2, "26.2", &[]);
    now.add("zoom", 2, "26.2", &["lib"]);
}

#[test]
fn a_new_instance_gets_its_mods_and_what_they_need() {
    let t = on_26_1();
    let (result, events) = t.update_answering(|_| panic!("nothing to ask"));
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.change.game, Some((None, "26.1".into())));
    assert!(changed.backups.is_empty());
    let lock = t.lock();
    assert_eq!(lock.loader.as_ref().unwrap().version, "0.19.0");
    assert_eq!(active(&lock), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
    for m in &lock.mods {
        assert!(t.launcher.store().contains(&m.file.unwrap()));
    }
    // Zoom's jar, then lib's, which zoom's says it needs.
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), 2);
    let steps: Vec<Step> = events
        .iter()
        .filter_map(|e| if let EventKind::Step(s) = e { Some(*s) } else { None })
        .collect();
    assert_eq!(steps.first(), Some(&Step::Importing));
    assert_eq!(steps.last(), Some(&Step::Committing));
    assert!(events.contains(&EventKind::Progress { done: 1, of: 1 }));
}

#[test]
fn nothing_new_is_up_to_date() {
    let t = on_26_1();
    t.changed();
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
    assert_eq!(t.fake.downloads.load(Ordering::Relaxed), 2);
}

#[test]
fn a_version_no_longer_listed_stays() {
    let t = on_26_1();
    t.changed();
    let mut now = t.fake.now();
    let zoom = now.versions.remove(&key("zoom")).unwrap();
    now.unlisted.extend(zoom);
    drop(now);
    assert!(matches!(t.update().unwrap().outcome, Outcome::UpToDate { .. }));
}

#[test]
fn a_game_bump_backs_up_worlds_first() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    bump(&t);
    // Unanswered, nothing changes.
    assert!(matches!(t.update().unwrap().outcome, Outcome::Unanswered));
    assert_eq!(t.lock().game.version, "26.1".into());
    assert!(t.instance.all_backups().unwrap().is_empty());

    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let (result, _) = t.update_answering(move |q| {
        if let Question::BackUp(ask) = q {
            seen.lock().unwrap().extend(ask.about().iter().map(|w| w.name.clone()));
            ask.answer(Vec::new());
        }
    });
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    assert_eq!(changed.change.game, Some((Some("26.1".into()), "26.2".into())));
    assert_eq!(changed.backups.len(), 1);
    assert!(changed.backups[0].path.is_file());
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-2"), ("zoom", "zoom-2")]));
    assert_eq!(*asked.lock().unwrap(), ["World"]);
}

#[test]
fn a_backup_can_be_skipped() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    t.world("Other");
    bump(&t);
    let (result, _) = t.update_answering(|q| {
        if let Question::BackUp(ask) = q {
            ask.answer(vec!["World".into()]);
        }
    });
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    let backed_up: Vec<_> = changed.backups.iter().map(|b| b.world.clone()).collect();
    assert_eq!(backed_up, ["Other"]);
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
#[cfg(unix)]
fn a_world_that_cant_be_backed_up_stops_the_bump_unless_skipped() {
    let t = on_26_1();
    t.changed();
    let world = t.world("Broken");
    std::os::unix::fs::symlink(t.folder.join("nowhere"), world.join("region")).unwrap();
    t.world("Fine");
    bump(&t);
    let answering = |go_on: Option<bool>| {
        move |q: &Question| match q {
            Question::BackUp(ask) => ask.answer(Vec::new()),
            Question::NotBackedUp(ask) => {
                if let Some(go_on) = go_on {
                    ask.answer(go_on);
                }
            }
        }
    };
    for go_on in [None, Some(false)] {
        let outcome = t.update_answering(answering(go_on)).0.unwrap().outcome;
        match (go_on, outcome) {
            (None, Outcome::Unanswered) => {}
            (Some(false), Outcome::NotBackedUp(not)) => {
                let names: Vec<_> = not.iter().map(|n| n.world.clone()).collect();
                assert_eq!(names, ["Broken"]);
            }
            (_, outcome) => panic!("{outcome:?}"),
        }
        assert_eq!(t.lock().game.version, "26.1".into());
        assert!(t.instance.all_backups().unwrap().is_empty());
    }

    let (result, _) = t.update_answering(answering(Some(true)));
    let Outcome::Changed(changed) = result.unwrap().outcome else { panic!() };
    let backed_up: Vec<_> = changed.backups.iter().map(|b| b.world.clone()).collect();
    assert_eq!(backed_up, ["Fine"]);
    assert_eq!(t.lock().game.version, "26.2".into());
}

#[test]
fn offline_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.fake.now().offline = true;
    assert!(matches!(t.update(), Err(UpdateError::Net(_))));
    assert_eq!(t.lock().game.version, "26.1".into());
}

#[test]
fn a_failed_download_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    let mut now = t.fake.now();
    let url = now.url("lib-2");
    now.files.remove(&url);
    drop(now);
    let Err(UpdateError::Download { file, .. }) = t.update() else { panic!() };
    assert_eq!(file, "lib-2.jar");
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
}

#[test]
fn cancelling_while_asked_changes_nothing() {
    let t = on_26_1();
    t.changed();
    t.world("World");
    bump(&t);
    let (asked, questions) = mpsc::channel();
    let asked = Mutex::new(asked);
    let job = t.launcher.update(t.id(), move |event| {
        if let EventKind::Question(question) = event.kind {
            // Kept, so that it isn't answered by being dropped.
            asked.lock().unwrap().send(question).unwrap();
        }
    });
    let question = questions.recv().unwrap();
    job.cancel();
    assert!(matches!(job.wait().unwrap(), Err(UpdateError::Cancelled)));
    drop(question);
    assert_eq!(t.lock().game.version, "26.1".into());
    assert!(t.instance.all_backups().unwrap().is_empty());
}

#[test]
fn a_mod_with_nothing_for_the_new_version_holds_it_back() {
    let t = on_26_1();
    t.changed();
    let mut now = t.fake.now();
    now.games = vec!["26.2", "26.1"];
    now.add("lib", 2, "26.2", &[]);
    drop(now);
    // Nothing says zoom can be dropped.
    let Outcome::UpToDate { passed_over } = t.update().unwrap().outcome else { panic!() };
    assert_eq!(passed_over.len(), 1);
    assert_eq!(passed_over[0].game, Some("26.2".into()));
    assert_eq!(t.lock().game.version, "26.1".into());
}

#[test]
fn several_projects_are_asked_about_at_once() {
    let names: Vec<String> = (0..12).map(|n| format!("m{n}")).collect();
    let t = Test::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    for name in &names {
        now.add(name, 1, "26.1", &[]);
    }
    drop(now);
    assert_eq!(active(&t.changed().change.lock).len(), 12);
    let most = t.fake.most.load(Ordering::SeqCst);
    assert!((2..=8).contains(&most), "{most}");
}

#[test]
fn a_failed_request_changes_nothing() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.fake.now().failing = Some(key("lib"));
    let Err(UpdateError::Net(Error::Status { url, .. })) = t.update() else { panic!() };
    assert_eq!(url, "modrinth:lib");
    assert_eq!(t.lock().game.version, "26.1".into());
}
