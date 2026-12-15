// SPDX-License-Identifier: GPL-2.0-or-later
//! Platforms that are made up, and a launcher of its own that uses them.
#![allow(dead_code, reason = "each test uses some of it")]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use jiff::Timestamp;
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use sunset_core::*;
use sunset_instance::{Instance, InstanceId};
use sunset_loader::{FabricVersions, LoaderError, Profile, ProfileLibrary};
use sunset_mojang::{Entry, JavaIndex};
use sunset_net::{
    BatchError, Cancel, Checksum, Client, Config, Download, Error, Event as NetEvent,
};
use sunset_types::*;
use zip::write::{SimpleFileOptions, ZipWriter};

/// What the platforms have, which tests change between updates.
#[derive(Default)]
pub struct Platforms {
    pub games: Vec<&'static str>,
    pub versions: BTreeMap<ModKey, Vec<Remote>>,
    /// Versions only found by their id.
    pub unlisted: Vec<Remote>,
    pub files: HashMap<String, Vec<u8>>,
    /// What Mojang lists, for launching. It's kept, so it's there offline too.
    pub entries: Vec<Entry>,
    /// What the platforms say about projects.
    pub projects: Vec<Project>,
    /// There is no CurseForge key.
    pub no_curseforge: bool,
    /// The SHA-1s that downloads were checked by.
    pub sha1_checked: Vec<Sha1Hash>,
    /// What each project's versions were last asked for since.
    pub since: BTreeMap<ModKey, Option<Timestamp>>,
    pub offline: bool,
    /// Asking about it fails.
    pub failing: Option<ModKey>,
    pub packs: BTreeMap<ModKey, Vec<RemotePack>>,
    /// Pack versions only found by their id.
    pub unlisted_packs: Vec<RemotePack>,
    /// Fabric's loader jar for servers, from where it's served, in every
    /// version.
    pub loader_jar: Option<(String, Vec<u8>)>,
    /// How often CurseForge's files were asked for by id.
    pub by_id: usize,
}

#[derive(Default)]
pub struct Fake {
    pub now: Mutex<Platforms>,
    pub downloads: AtomicUsize,
    /// Projects being asked about now, and the most at once.
    pub asking: AtomicUsize,
    pub most: AtomicUsize,
}

impl Fake {
    pub fn now(&self) -> std::sync::MutexGuard<'_, Platforms> {
        self.now.lock().unwrap()
    }

    pub fn offline(&self) -> Result<(), Error> {
        match self.now().offline {
            true => Err(Error::Status { url: "made up".into(), code: 503, message: String::new() }),
            false => Ok(()),
        }
    }
}

impl Sources for Fake {
    fn search(&self, on: Source, search: &Search) -> Result<Option<Found>, Error> {
        self.offline()?;
        let now = self.now();
        if on == Source::CurseForge && now.no_curseforge {
            return Ok(None);
        }
        let query = search.query.to_lowercase();
        let hits: Vec<Hit> = now
            .projects
            .iter()
            .filter(|p| p.key.source() == on && p.title.to_lowercase().contains(&query))
            .filter(|p| search.kind == Kind::Other || p.kind == search.kind)
            .map(|p| Hit {
                project: p.clone(),
                description: format!("About {}.", p.title),
                author: String::new(),
                downloads: 0,
            })
            .collect();
        let total = hits.len() as u64;
        Ok(Some(Found { hits: hits.into_iter().take(search.limit as usize).collect(), total }))
    }

    fn game_versions(&self) -> Result<Vec<GameVersion>, Error> {
        self.offline()?;
        let games = self.now().games.clone();
        let count = games.len() as i64;
        Ok(games
            .into_iter()
            .enumerate()
            .map(|(i, id)| GameVersion {
                id: id.into(),
                kind: VersionKind::Release,
                april_fools: false,
                data_version: None,
                fabric_id: None,
                // A day apart, long after any mod's version.
                released: Timestamp::from_second((count - i as i64) * 86_400).ok(),
            })
            .collect())
    }

    fn fabric(&self) -> Result<FabricVersions, Error> {
        self.offline()?;
        let loader = LoaderVersion { version: "0.19.0".into(), stable: true };
        let games = self.now().games.iter().map(|&g| g.into()).collect::<BTreeSet<_>>();
        Ok(FabricVersions::new(vec![loader], games))
    }

    fn game(&self, id: &GameVersionId) -> Result<Option<Entry>, Error> {
        Ok(self.now().entries.iter().find(|e| e.game_id() == *id).cloned())
    }

    /// Tests use a Java of their own.
    fn java(&self) -> Result<JavaIndex, Error> {
        Ok(serde_json::from_str("{}").unwrap())
    }

    fn fabric_profile(
        &self,
        _: &GameVersionId,
        loader: &str,
        side: Side,
    ) -> Result<Option<Profile>, LoaderError> {
        // A server's folder of its own needs the loader's jar.
        let jar = self.now().loader_jar.clone().filter(|_| side == Side::Server);
        let libraries = jar.into_iter().map(|(url, jar)| ProfileLibrary {
            name: format!("net.fabricmc:fabric-loader:{loader}").parse().unwrap(),
            url,
            checksum: sunset_net::Checksum::Sha1(sha1(&jar)),
            size: Some(jar.len() as u64),
        });
        Ok(Some(Profile {
            main_class: "fabric.Main".into(),
            game_arguments: Vec::new(),
            jvm_arguments: Vec::new(),
            libraries: libraries.collect(),
        }))
    }

    fn curseforge(&self) -> bool {
        !self.now().no_curseforge
    }

    fn versions(
        &self,
        key: &ModKey,
        _: Option<Loader>,
        since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error> {
        self.offline()?;
        self.now().since.insert(key.clone(), since);
        let asking = self.asking.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(asking, Ordering::SeqCst);
        // Long enough for the others to start.
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.asking.fetch_sub(1, Ordering::SeqCst);
        let now = self.now();
        if now.failing.as_ref() == Some(key) {
            return Err(Error::Status { url: key.to_string(), code: 500, message: String::new() });
        }
        let found = now.versions.get(key).cloned();
        // CurseForge's are listed newest first, and may stop at `since`.
        let since = since.filter(|_| matches!(key, ModKey::CurseForge(_)));
        let since = |r: &Remote| since.is_none_or(|since| r.version.published >= since);
        Ok(found.map(|list| list.into_iter().filter(since).collect()))
    }

    fn project(&self, key: &ModKey) -> Result<Option<Project>, Error> {
        self.offline()?;
        let now = self.now();
        let found = now.projects.iter().find(|p| match key {
            ModKey::Modrinth(id) => {
                p.key == *key || (p.slug == *id && matches!(p.key, ModKey::Modrinth(_)))
            }
            _ => p.key == *key,
        });
        Ok(found.cloned())
    }

    fn project_by_slug(&self, slug: &str, kind: Kind) -> Result<Option<Project>, Error> {
        self.offline()?;
        let now = self.now();
        let found = now.projects.iter().find(|p| {
            matches!(p.key, ModKey::CurseForge(_))
                && p.slug == slug
                && (kind == Kind::Other || p.kind == kind)
        });
        Ok(found.cloned())
    }

    fn versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<Remote>, Error> {
        self.offline()?;
        let now = self.now();
        let all = now.versions.values().flatten().chain(&now.unlisted);
        let wanted = |r: &&Remote| ids.iter().any(|(k, id)| r.key == *k && r.version.id == *id);
        Ok(all.filter(wanted).cloned().collect())
    }

    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error> {
        self.offline()?;
        Ok(self.now().packs.get(key).cloned())
    }

    fn pack_versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<RemotePack>, Error> {
        self.offline()?;
        let now = self.now();
        let all = now.packs.values().flatten().chain(&now.unlisted_packs);
        let wanted = |r: &&RemotePack| ids.iter().any(|(k, id)| r.key == *k && r.version.id == *id);
        Ok(all.filter(wanted).cloned().collect())
    }

    fn files_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<(Kind, Remote)>, Error> {
        self.offline()?;
        let mut now = self.now();
        now.by_id += 1;
        let all = now.versions.values().flatten().chain(&now.unlisted);
        let wanted = |r: &&Remote| {
            matches!(r.key, ModKey::CurseForge(_))
                && ids.iter().any(|(k, id)| r.key == *k && r.version.id == *id)
        };
        let kind = |r: &Remote| {
            let project = now.projects.iter().find(|p| p.key == r.key).map(|p| p.kind);
            let guess = if r.version.loaders.is_empty() { Kind::ResourcePack } else { Kind::Mod };
            project.unwrap_or(guess)
        };
        Ok(all.filter(wanted).map(|r| (kind(r), r.clone())).collect())
    }

    fn versions_by_hash(&self, hashes: &[FileHash]) -> Result<BTreeMap<FileHash, Remote>, Error> {
        self.offline()?;
        let now = self.now();
        let all = now.versions.values().flatten();
        let found = all.filter(|r| r.version.file.is_some_and(|h| hashes.contains(&h)));
        Ok(found.map(|r| (r.version.file.unwrap(), r.clone())).collect())
    }

    fn versions_by_fingerprint(&self, prints: &[u32]) -> Result<BTreeMap<u32, Remote>, Error> {
        self.offline()?;
        let now = self.now();
        if now.no_curseforge {
            return Ok(BTreeMap::new());
        }
        let mut found = BTreeMap::new();
        let curseforge =
            now.versions.values().flatten().filter(|r| r.key.source() == Source::CurseForge);
        for remote in curseforge {
            let Some(bytes) = remote.file.url.as_ref().and_then(|url| now.files.get(url)) else {
                continue;
            };
            let print = sunset_curseforge::fingerprint(Cursor::new(bytes)).unwrap();
            if prints.contains(&print) {
                found.entry(print).or_insert_with(|| remote.clone());
            }
        }
        Ok(found)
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
            if let Some(Checksum::Sha1(sha1)) = download.checksum {
                self.now().sha1_checked.push(sha1);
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
pub fn jar(id: &str, version: &str, depends: &[&str]) -> Vec<u8> {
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

pub fn key(name: &str) -> ModKey {
    ModKey::Modrinth(name.into())
}

impl Platforms {
    /// Version `n` of a mod, for `game`. It requires `requires`, on its platform
    /// and in its jar.
    pub fn add(&mut self, name: &str, n: u32, game: &str, requires: &[&str]) {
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
        let checksum = Checksum::Sha512(hash);
        let file =
            RemoteFile { url: Some(url.clone()), page: None, name: file_name, size, checksum };
        self.versions.entry(key(name)).or_default().push(Remote { key: key(name), version, file });
        self.files.insert(url, bytes);
    }

    /// Version `n` of the CurseForge project `id`, a mod for `game` if `loader`
    /// says, or else a resource pack, which gives only a SHA-1. Without
    /// `distributable`, only a person can download it.
    pub fn add_curseforge(
        &mut self,
        id: u32,
        n: u32,
        game: &str,
        loader: bool,
        distributable: bool,
    ) {
        let name = format!("cf{id}");
        let bytes = match loader {
            true => jar(&name, &format!("{n}.0"), &[]),
            false => format!("resource pack {id} {n}").into_bytes(),
        };
        let extension = if loader { "jar" } else { "zip" };
        let file_name: FileName = format!("{name}-{n}.{extension}").parse().unwrap();
        let url = format!("https://example.com/{file_name}");
        let version = ModVersion {
            id: format!("{}", id * 1000 + n).into(),
            number: String::new(),
            channel: Channel::Release,
            published: Timestamp::from_second(i64::from(n)).unwrap(),
            game_versions: vec![game.into()],
            loaders: if loader { vec![Loader::Fabric] } else { Vec::new() },
            requires: Vec::new(),
            sides: Sides::default(),
            file: None,
            file_name: Some(file_name.clone()),
            manual_download: !distributable,
            jar: Jar::Unread,
        };
        let file = RemoteFile {
            url: distributable.then(|| url.clone()),
            page: Some(format!("https://www.curseforge.com/minecraft/x/{name}/download/{n}")),
            name: file_name,
            size: bytes.len() as u64,
            checksum: Checksum::Sha1(sha1(&bytes)),
        };
        let key = ModKey::CurseForge(id.to_string());
        self.versions.entry(key.clone()).or_default().push(Remote { key, version, file });
        self.files.insert(url, bytes);
    }

    /// A project Modrinth knows by `slug`, whose id is `slug` in capitals.
    pub fn project(&mut self, slug: &str, kind: Kind) {
        self.projects.push(Project {
            key: key(&slug.to_uppercase()),
            slug: slug.into(),
            title: format!("The {slug}"),
            kind,
        });
    }

    /// Version `n` of the CurseForge pack `id`, made for `game` and Fabric
    /// Loader 0.18.1, which gives only a SHA-1. It names version `n` of each
    /// project `named` (and whether it's required), and has `inside` in its
    /// overrides.
    pub fn add_curseforge_pack(
        &mut self,
        id: u32,
        n: u32,
        game: &str,
        named: &[(u32, u32, bool)],
        inside: &[(&str, &[u8])],
    ) {
        let files: Vec<Value> = named
            .iter()
            .map(|(p, v, required)| json!({"projectID": p, "fileID": p * 1000 + v, "required": required}))
            .collect();
        let manifest = json!({
            "minecraft": {
                "version": game,
                "modLoaders": [{"id": "fabric-0.18.1", "primary": true}],
            },
            "manifestType": "minecraftModpack",
            "manifestVersion": 1,
            "name": format!("cf{id}"),
            "version": format!("{n}.0"),
            "author": "someone",
            "files": files,
            "overrides": "overrides",
        });
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("manifest.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        for (path, bytes) in inside {
            zip.start_file(format!("overrides/{path}"), SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let name = format!("cf{id}");
        let file_name: FileName = format!("{name}-{n}.zip").parse().unwrap();
        let url = format!("https://example.com/{file_name}");
        let version = PackVersion {
            id: format!("{}", id * 1000 + n).into(),
            number: format!("{name} {n}"),
            channel: Channel::Release,
            published: Timestamp::from_second(i64::from(n)).unwrap(),
            game_versions: vec![game.into()],
            loaders: vec![Loader::Fabric],
            manual_download: false,
            contents: None,
        };
        let file = RemoteFile {
            url: Some(url.clone()),
            page: Some(format!(
                "https://www.curseforge.com/minecraft/modpacks/{name}/download/{n}"
            )),
            name: file_name,
            size: bytes.len() as u64,
            checksum: Checksum::Sha1(sha1(&bytes)),
        };
        let key = ModKey::CurseForge(id.to_string());
        self.packs.entry(key.clone()).or_default().push(RemotePack { key, version, file });
        self.files.insert(url, bytes);
    }

    /// A project CurseForge knows by `slug` and `id`.
    pub fn curseforge_project(&mut self, slug: &str, id: u32, kind: Kind) {
        self.projects.push(Project {
            key: ModKey::CurseForge(id.to_string()),
            slug: slug.into(),
            title: format!("The {slug}"),
            kind,
        });
    }

    pub fn url(&self, version: &str) -> String {
        let mut all = self.versions.values().flatten();
        all.find(|r| r.version.id.as_str() == version).unwrap().file.url.clone().unwrap()
    }
}

/// A file in a pack.
pub enum InPack {
    /// In its index, to be downloaded, with what it is on the client and the
    /// server.
    Listed { path: &'static str, bytes: Vec<u8>, client: &'static str, server: &'static str },
    /// In `overrides/` or another such folder.
    Inside { folder: &'static str, path: &'static str, bytes: Vec<u8> },
}

impl InPack {
    pub fn listed(path: &'static str, bytes: impl Into<Vec<u8>>) -> Self {
        Self::Listed { path, bytes: bytes.into(), client: "required", server: "required" }
    }

    pub fn optional(path: &'static str, bytes: impl Into<Vec<u8>>) -> Self {
        Self::Listed { path, bytes: bytes.into(), client: "optional", server: "required" }
    }

    pub fn client_only(path: &'static str, bytes: impl Into<Vec<u8>>) -> Self {
        Self::Listed { path, bytes: bytes.into(), client: "required", server: "unsupported" }
    }

    pub fn inside(path: &'static str, bytes: impl Into<Vec<u8>>) -> Self {
        Self::Inside { folder: "overrides", path, bytes: bytes.into() }
    }

    /// In `server-overrides/`.
    pub fn for_server(path: &'static str, bytes: impl Into<Vec<u8>>) -> Self {
        Self::Inside { folder: "server-overrides", path, bytes: bytes.into() }
    }
}

pub fn sha512(bytes: &[u8]) -> FileHash {
    FileHash::from_bytes(Sha512::digest(bytes).into())
}

impl Platforms {
    /// Version `n` of the pack `name`, made for `game` and Fabric Loader 0.18.1.
    pub fn add_pack(&mut self, name: &str, n: u32, game: &str, files: Vec<InPack>) {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut listed = Vec::new();
        for file in files {
            match file {
                InPack::Listed { path, bytes, client, server } => {
                    let url = format!("https://example.com/{name}-{n}/{path}");
                    listed.push(serde_json::json!({
                        "path": path,
                        "hashes": { "sha512": sha512(&bytes).to_hex() },
                        "env": { "client": client, "server": server },
                        "downloads": [url],
                        "fileSize": bytes.len(),
                    }));
                    self.files.insert(url, bytes);
                }
                InPack::Inside { folder, path, bytes } => {
                    zip.start_file(format!("{folder}/{path}"), SimpleFileOptions::default())
                        .unwrap();
                    zip.write_all(&bytes).unwrap();
                }
            }
        }
        let index = serde_json::json!({
            "formatVersion": 1,
            "game": "minecraft",
            "versionId": format!("{n}.0"),
            "name": name,
            "files": listed,
            "dependencies": { "minecraft": game, "fabric-loader": "0.18.1" },
        });
        zip.start_file("modrinth.index.json", SimpleFileOptions::default()).unwrap();
        zip.write_all(index.to_string().as_bytes()).unwrap();
        self.add_pack_file(name, n, game, zip.finish().unwrap().into_inner());
    }

    /// Version `n` of the pack `name`, listed for `game`, whose file is `bytes`.
    pub fn add_pack_file(&mut self, name: &str, n: u32, game: &str, bytes: Vec<u8>) {
        let file_name: FileName = format!("{name}-{n}.mrpack").parse().unwrap();
        let url = format!("https://example.com/{file_name}");
        let hash = sha512(&bytes);
        let version = PackVersion {
            id: format!("{name}-{n}").into(),
            number: format!("{n}.0"),
            channel: Channel::Release,
            published: Timestamp::from_second(i64::from(n)).unwrap(),
            game_versions: vec![game.into()],
            loaders: vec![Loader::Fabric],
            manual_download: false,
            contents: None,
        };
        let size = bytes.len() as u64;
        let checksum = Checksum::Sha512(hash);
        let file =
            RemoteFile { url: Some(url.clone()), page: None, name: file_name, size, checksum };
        let remote = RemotePack { key: key(name), version, file };
        self.packs.entry(key(name)).or_default().push(remote);
        self.files.insert(url, bytes);
    }

    /// The jar of a version added with `add`.
    pub fn jar_of(&self, version: &str) -> Vec<u8> {
        self.files[&self.url(version)].clone()
    }
}

/// A launcher of its own, removed afterwards.
pub struct Test {
    pub folder: PathBuf,
    pub fake: Arc<Fake>,
    pub launcher: Launcher,
    pub instance: Instance,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

impl Test {
    pub fn new(mods: &[&str]) -> Self {
        Self::make(mods, false)
    }

    /// With a portable server, in `server/` of its folder, whose EULA is
    /// accepted.
    pub fn portable(mods: &[&str]) -> Self {
        Self::make(mods, true)
    }

    fn make(mods: &[&str], portable: bool) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("sunset-core-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        let downloads = folder.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let dirs = Dirs {
            data: folder.join("data"),
            config: folder.join("config"),
            downloads: Some(downloads),
        };
        let fake = Arc::new(Fake::default());
        // The game's files come from a local server.
        let config = Config { https_only: false, retry_delay: Duration::ZERO, ..Config::default() };
        let launcher = Launcher::open_with(dirs, Client::new(config), fake.clone()).unwrap();
        let spec = Spec {
            name: "Test".into(),
            account: None,
            game: GameSpec {
                runtime: "java".into(),
                side: if portable { Side::Server } else { Side::Client },
                policy: GamePolicy::LatestRelease,
                version: None,
                april_fools: false,
                standalone: false,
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
        let instances = launcher.instances();
        let instance = match portable {
            true => {
                instances.create_in(&folder.join("server"), &spec, &[("eula.txt", "eula=true\n")])
            }
            false => instances.create(&spec),
        };
        let instance = instance.unwrap();
        Self { folder, fake, launcher, instance }
    }

    /// Where files only a person can download are looked for.
    pub fn downloads(&self) -> PathBuf {
        self.folder.join("downloads")
    }

    pub fn id(&self) -> InstanceId {
        self.instance.id().clone()
    }

    /// Updates, answering each question with `answer`. Questions aren't among
    /// the events, which would keep them from being dropped unanswered.
    pub fn update_answering(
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

    /// Gives the instance the pack `name`, which the game version follows.
    pub fn follow_pack(&self, name: &str) {
        self.follow(key(name));
    }

    /// Gives the instance the pack `key`, which the game version follows.
    pub fn follow(&self, key: ModKey) {
        let claim = self.instance.claim(self.launcher.store()).unwrap();
        claim
            .edit(|spec| {
                spec.game.policy = GamePolicy::FollowPack;
                spec.pack = Some(PackSpec {
                    key,
                    policy: PackPolicy::LATEST,
                    version: None,
                    droppable: Droppable::Auto,
                    disabled: Vec::new(),
                    enabled: Vec::new(),
                });
            })
            .unwrap();
    }

    pub fn update(&self) -> Result<Updated, UpdateError> {
        self.update_answering(|_| {}).0
    }

    pub fn changed(&self) -> Changed {
        match self.update().unwrap().outcome {
            Outcome::Changed(changed) => *changed,
            other => panic!("{other:?}"),
        }
    }

    pub fn lock(&self) -> Lock {
        self.instance.lock().unwrap().unwrap()
    }

    pub fn world(&self, name: &str) -> PathBuf {
        let world = self.instance.game().join("saves").join(name);
        fs::create_dir_all(&world).unwrap();
        fs::write(world.join("level.dat"), b"made up").unwrap();
        world
    }
}

/// Each mod's version, if it's active.
pub fn active(lock: &Lock) -> Vec<(String, String)> {
    let active = lock.mods.iter().filter(|m| m.status == Status::Active);
    let mut found: Vec<_> =
        active.map(|m| (m.key.to_string(), m.version_id.as_ref().unwrap().to_string())).collect();
    found.sort();
    found
}

pub fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (format!("modrinth:{k}"), (*v).to_owned())).collect()
}

/// `zoom` needs `lib`, and both have a version for 26.1.
pub fn on_26_1() -> Test {
    on_26_1_in(Test::new(&["zoom"]))
}

/// The same, for a portable server.
pub fn portable_on_26_1() -> Test {
    on_26_1_in(Test::portable(&["zoom"]))
}

fn on_26_1_in(t: Test) -> Test {
    let mut now = t.fake.now();
    now.games = vec!["26.1"];
    now.add("lib", 1, "26.1", &[]);
    now.add("zoom", 1, "26.1", &["lib"]);
    drop(now);
    t
}

/// Then 26.2 comes out, with versions of both.
pub fn bump(t: &Test) {
    let mut now = t.fake.now();
    now.games = vec!["26.2", "26.1"];
    now.add("lib", 2, "26.2", &[]);
    now.add("zoom", 2, "26.2", &["lib"]);
}

/// Answers by path, and with 404 to everything else.
pub struct Server {
    pub base: String,
    answers: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl Server {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answers: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let shared = answers.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut head = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                while reader.read_line(&mut head).unwrap_or(0) > 2 {}
                let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                let (code, body) = match shared.lock().unwrap().get(&path) {
                    Some(body) => (200, body.clone()),
                    None => (404, Vec::new()),
                };
                let length = body.len();
                let head =
                    format!("HTTP/1.1 {code} X\r\nconnection: close\r\ncontent-length: {length}");
                let _ = write!(stream, "{head}\r\n\r\n").and_then(|()| stream.write_all(&body));
            }
        });
        Self { base, answers }
    }

    /// Answers 404 for `path` from now on.
    pub fn forget(&self, path: &str) {
        self.answers.lock().unwrap().remove(path);
    }

    /// What version JSONs say about a file.
    pub fn file(&self, path: &str, contents: &[u8]) -> serde_json::Value {
        self.answers.lock().unwrap().insert(path.to_owned(), contents.to_vec());
        let url = format!("{}{path}", self.base);
        serde_json::json!({ "url": url, "sha1": sha1(contents), "size": contents.len() })
    }
}

pub fn sha1(bytes: &[u8]) -> Sha1Hash {
    use sha1::Sha1;
    Sha1Hash::from_bytes(Sha1::digest(bytes).into())
}

/// Mojang's 26.1 and 26.2, each with what a launch needs, from `server`.
pub fn serve_games(t: &Test, server: &Server) {
    let loader = loader_jar();
    server.file("/fabric-loader.jar", &loader);
    t.fake.now().loader_jar = Some((format!("{}/fabric-loader.jar", server.base), loader));
    for id in ["26.1", "26.2"] {
        let client = server.file(&format!("/{id}/client.jar"), id.as_bytes());
        let mut index = server.file("/index.json", b"{\"objects\": {}}");
        index["id"] = json!("30");
        index["totalSize"] = json!(0);
        let mut log = server.file("/log.xml", b"<Configuration/>");
        log["id"] = json!("client.xml");
        let platforms =
            ["linux", "linux-arm64", "macos", "macos-arm64", "windows", "windows-arm64"];
        let libraries: Vec<Value> = platforms
            .iter()
            .map(|p| {
                let mut artifact = server.file(&format!("/lwjgl-{p}.jar"), p.as_bytes());
                artifact["path"] = json!(format!("org/lwjgl/lwjgl/3/lwjgl-3-natives-{p}.jar"));
                json!({
                    "name": format!("org.lwjgl:lwjgl:3:natives-{p}"),
                    "downloads": { "artifact": artifact },
                })
            })
            .collect();
        let server_jar = server.file(&format!("/{id}/server.jar"), &server_jar());
        let version = json!({
            "id": id,
            "type": "release",
            "mainClass": "main.Main",
            "javaVersion": { "component": "java-runtime-x", "majorVersion": 25 },
            "arguments": { "game": ["--version", "${version_name}"], "jvm": [] },
            "libraries": libraries,
            "downloads": { "client": client, "server": server_jar },
            "assetIndex": index,
            "logging": {
                "client": { "argument": "-Dlog4j.configurationFile=${path}", "file": log },
            },
        })
        .to_string();
        server.file(&format!("/{id}.json"), version.as_bytes());
        t.fake.now().entries.push(Entry {
            id: id.parse().unwrap(),
            kind: VersionKind::Release,
            url: format!("{}/{id}.json", server.base),
            sha1: sha1(version.as_bytes()),
            release_time: Timestamp::UNIX_EPOCH,
        });
    }
}

/// Fabric's loader, which says what starts a server with it.
pub fn loader_jar() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Main-Class: fabric.ServerLauncher\r\n").unwrap();
    zip.finish().unwrap().into_inner()
}

/// A server as it was before 1.18, with everything in it.
pub fn server_jar() -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("META-INF/MANIFEST.MF", SimpleFileOptions::default()).unwrap();
    zip.write_all(b"Main-Class: server.Main\r\n").unwrap();
    zip.finish().unwrap().into_inner()
}
