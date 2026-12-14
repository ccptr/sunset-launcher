// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use jiff::Timestamp;
use sunset_loader::FabricVersions;
use sunset_net::{Cancel, Checksum, Download};
use sunset_resolve::Catalog;
use sunset_store::Store;
use sunset_types::{
    Channel, FileHash, GamePolicy, GameVersion, GameVersionId, Group, Jar, Loader, LoaderVersion,
    Lock, ModKey, ModVersion, PackFile, PackPath, PackVersion, Sides, Spec, VersionId, VersionKind,
};

use crate::pack::{self, Notes, Waiting};
use crate::{
    Launcher, ManualDownload, Remote, RemoteFile, RemotePack, Sources, UnreadablePack, UpdateError,
};

/// What exists for one instance, as far as is known: what its platforms list, and
/// what the jars in the store say.
#[derive(Debug, Default)]
pub(crate) struct Known {
    games: Vec<GameVersion>,
    fabric: Option<FabricVersions>,
    mods: BTreeMap<ModKey, Vec<ModVersion>>,
    /// The pack's versions; those read have their contents.
    packs: BTreeMap<ModKey, Vec<PackVersion>>,
    /// The file of each pack version.
    pack_files: HashMap<VersionId, FileHash>,
    /// What else there is to know about each pack version read.
    notes: HashMap<VersionId, Notes>,
    /// Where to download each file.
    files: HashMap<FileHash, Fetch>,
    /// Where to download the files of versions whose SHA-512 isn't known yet,
    /// as CurseForge gives none. Pack versions' too, by the pack's key.
    unhashed: HashMap<(ModKey, VersionId), Fetch>,
    /// The files of the pack versions read, by their ids, that go in their
    /// contents once their SHA-512s are known.
    waiting: Vec<(VersionId, Waiting)>,
    /// Mods' versions from before this can't be chosen.
    since: Option<Timestamp>,
    /// What the instance's mods are for.
    loader: Option<Loader>,
    /// The game versions the instance may move to.
    relevant: BTreeSet<GameVersionId>,
}

/// Where a file can be downloaded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetch {
    /// Tried in order. Empty if only a person can download it, from `page`.
    pub urls: Vec<String>,
    pub page: Option<String>,
    /// What it's called, to say which one can't be downloaded.
    pub name: String,
    pub size: u64,
    pub checksum: Checksum,
}

impl Fetch {
    pub fn download(&self, to: PathBuf) -> Download {
        Download {
            urls: self.urls.clone(),
            to,
            checksum: Some(self.checksum),
            size: Some(self.size),
        }
    }

    /// Only a person can download it.
    pub fn manual(&self) -> Option<ManualDownload> {
        self.urls.is_empty().then(|| ManualDownload {
            name: self.name.clone(),
            page: self.page.clone().unwrap_or_default(),
        })
    }
}

impl From<RemoteFile> for Fetch {
    fn from(file: RemoteFile) -> Self {
        Self {
            urls: file.url.into_iter().collect(),
            page: file.page,
            name: file.name.to_string(),
            size: file.size,
            checksum: file.checksum,
        }
    }
}

impl Catalog for Known {
    fn game_versions(&self) -> &[GameVersion] {
        &self.games
    }

    fn loader_versions(&self, loader: Loader, game: &GameVersionId) -> &[LoaderVersion] {
        match (loader, &self.fabric) {
            (Loader::Fabric, Some(fabric)) => fabric.for_game(game),
            _ => &[],
        }
    }

    fn mod_versions(&self, key: &ModKey) -> &[ModVersion] {
        self.mods.get(key).map_or(&[], Vec::as_slice)
    }

    fn pack_versions(&self, key: &ModKey) -> &[PackVersion] {
        self.packs.get(key).map_or(&[], Vec::as_slice)
    }
}

impl Known {
    /// Everything that `spec` and `lock` name, and what that depends on. Jars
    /// read before are known as read.
    pub fn fetch(
        launcher: &Launcher,
        spec: &Spec,
        lock: Option<&Lock>,
        cancel: &Cancel,
    ) -> Result<Self, UpdateError> {
        let (sources, store) = (launcher.sources(), launcher.store());
        // What CurseForge's projects depend on is on CurseForge too.
        if needs_curseforge(spec, lock) && !sources.curseforge() {
            return Err(UpdateError::NoKey(launcher.dirs().settings()));
        }
        let loader = spec.loader.as_ref().map(|l| l.kind);
        let games = sources.game_versions()?;
        let relevant = relevant(spec, lock, &games);
        let since = since(&games, &relevant);
        let mut known = Self { games, loader, relevant, since, ..Self::default() };
        known.fabric = match loader {
            Some(Loader::Fabric) => Some(sources.fabric()?),
            Some(Loader::NeoForge) => return Err(UpdateError::NotYet("NeoForge")),
            None => None,
        };
        if let Some(pack) = &spec.pack {
            let mut found = sources.pack_versions(&pack.key)?.unwrap_or_default();
            // The one installed, if it's no longer listed.
            let locked = lock.and_then(|l| l.pack.as_ref()).filter(|l| l.key == pack.key);
            if let Some(locked) = locked
                && !found.iter().any(|r| r.version.id == locked.version_id)
            {
                let ids = [(pack.key.clone(), locked.version_id.clone())];
                let gone = sources.pack_versions_by_id(&ids)?;
                found.extend(gone.into_iter().filter(|r| r.key == pack.key));
            }
            let mut versions = Vec::new();
            for remote in found {
                let id = remote.version.id.clone();
                // CurseForge's are found by their SHA-1s if they were before.
                let hash = match remote.file.checksum {
                    Checksum::Sha512(hash) => Some(hash),
                    Checksum::Sha1(sha1) => store.by_sha1(&sha1),
                };
                match hash {
                    Some(hash) => {
                        known.pack_files.insert(id, hash);
                        known.files.insert(hash, remote.file.into());
                    }
                    None => {
                        known.unhashed.insert((pack.key.clone(), id), remote.file.into());
                    }
                }
                versions.push(remote.version);
            }
            known.packs.insert(pack.key.clone(), versions);
        }

        // A mod's versions are for the loader, resource and shader packs' for any.
        // The pack's mods are what its file says, once it's read.
        let mut queue = Vec::new();
        let content = spec.resource_packs.iter().chain(&spec.shader_packs).map(|m| &m.key);
        queue.extend(spec.mods.iter().map(|m| (m.key.clone(), loader)));
        queue.extend(content.map(|key| (key.clone(), None)));
        if let Some(lock) = lock {
            let content = lock.resource_packs.iter().chain(&lock.shader_packs);
            let mods = lock.mods.iter().filter(|m| m.group == Group::User);
            queue.extend(mods.map(|m| (m.key.clone(), loader)));
            queue.extend(content.map(|c| (c.key.clone(), None)));
        }
        known.fetch_mods(sources, store, spec, queue, cancel)?;

        // Those the lock or spec names that their platform no longer lists, or
        // that are older than CurseForge was asked for.
        let mut named: Vec<(&ModKey, Option<&VersionId>)> = Vec::new();
        if let Some(lock) = lock {
            let mods = lock.mods.iter().filter(|m| m.group == Group::User);
            named.extend(mods.map(|m| (&m.key, m.version_id.as_ref())));
            let content = lock.resource_packs.iter().chain(&lock.shader_packs);
            named.extend(content.map(|c| (&c.key, c.version_id.as_ref())));
        }
        let pinned = spec.mods.iter().chain(&spec.resource_packs).chain(&spec.shader_packs);
        named.extend(pinned.map(|m| (&m.key, m.version.as_ref())));
        let mut gone: Vec<(ModKey, VersionId)> = Vec::new();
        for (key, id) in named {
            let Some(id) = id else { continue };
            let listed = known.mod_versions(key).iter().any(|v| v.id == *id);
            let platform = matches!(key, ModKey::Modrinth(_) | ModKey::CurseForge(_));
            let pair = (key.clone(), id.clone());
            if platform && !listed && !gone.contains(&pair) {
                gone.push(pair);
            }
        }
        if !gone.is_empty() {
            let is_mod = |key: &ModKey| lock.is_some_and(|l| l.mods.iter().any(|m| m.key == *key));
            for remote in sources.versions_by_id(&gone)? {
                let is_mod = is_mod(&remote.key);
                let key = remote.key.clone();
                let version = known.add(store, remote, is_mod);
                known.mods.entry(key).or_default().push(version);
            }
        }
        Ok(known)
    }

    /// The versions of those in `queue`, and in rounds what they require.
    fn fetch_mods(
        &mut self,
        sources: &dyn Sources,
        store: &Store,
        spec: &Spec,
        mut queue: Vec<(ModKey, Option<Loader>)>,
        cancel: &Cancel,
    ) -> Result<(), UpdateError> {
        let in_spec = |key: &ModKey| {
            spec.mods
                .iter()
                .chain(&spec.resource_packs)
                .chain(&spec.shader_packs)
                .find(|m| m.key == *key)
        };
        // In rounds: what is named, then what that requires, and so on.
        while !queue.is_empty() {
            if cancel.is_cancelled() {
                return Err(UpdateError::Cancelled);
            }
            let mut asks: Vec<(ModKey, Option<Loader>)> = Vec::new();
            for (key, filter) in queue.drain(..) {
                if self.mods.contains_key(&key) || asks.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                match &key {
                    ModKey::Modrinth(_) | ModKey::CurseForge(_) => asks.push((key, filter)),
                    ModKey::Local(hash) => {
                        let versions = match in_spec(&key) {
                            Some(m) => vec![local(store, hash, m.file_name.clone())?],
                            // It's gone, or the pack's, and nothing can depend on it.
                            None => Vec::new(),
                        };
                        self.mods.insert(key, versions);
                    }
                }
            }
            let found = versions_of(sources, &asks, self.since, cancel)?;
            for ((key, filter), found) in asks.into_iter().zip(found) {
                let mut versions = Vec::new();
                for remote in found.into_iter().filter(|r| r.key == key) {
                    versions.push(self.add(store, remote, filter.is_some()));
                }
                // A dependency of one that may be chosen.
                let wanted = versions.iter().filter(|v| {
                    filter.is_some() && v.game_versions.iter().any(|g| self.relevant.contains(g))
                });
                queue.extend(wanted.flat_map(|v| &v.requires).map(|r| (r.clone(), filter)));
                self.mods.insert(key, versions);
            }
        }
        Ok(())
    }

    /// Takes in where to get the files of `remotes`, versions the lock has.
    pub fn add_versions(&mut self, store: &Store, remotes: Vec<Remote>) {
        for remote in remotes {
            let key = remote.key.clone();
            let version = self.add(store, remote, false);
            self.mods.entry(key).or_default().push(version);
        }
    }

    /// Takes in where to get a pack version's file. Its hash, if it's known.
    pub fn add_pack(&mut self, store: &Store, remote: RemotePack) -> Option<FileHash> {
        let id = remote.version.id.clone();
        let hash = match remote.file.checksum {
            Checksum::Sha512(hash) => Some(hash),
            Checksum::Sha1(sha1) => store.by_sha1(&sha1),
        };
        match hash {
            Some(hash) => {
                self.pack_files.insert(id, hash);
                self.files.insert(hash, remote.file.into());
            }
            None => {
                self.unhashed.insert((remote.key.clone(), id), remote.file.into());
            }
        }
        self.packs.entry(remote.key).or_default().push(remote.version);
        hash
    }

    /// Takes in where to get what the pack version `id` names, as it was read.
    pub fn add_read(&mut self, id: &VersionId, read: pack::Read) {
        for (hash, fetch) in read.fetch {
            self.files.entry(hash).or_insert(fetch);
        }
        for (at, fetch) in read.unhashed {
            self.unhashed.entry(at).or_insert(fetch);
        }
        self.waiting.extend(read.waiting.into_iter().map(|w| (id.clone(), w)));
    }

    /// The version whose file a pack puts at `path`, if its SHA-512 isn't
    /// known yet.
    pub fn waiting_at(&self, path: &PackPath) -> Option<(&ModKey, &VersionId)> {
        let (_, waiting) = self.waiting.iter().find(|(_, w)| w.path == *path)?;
        Some((&waiting.key, &waiting.id))
    }

    /// Knowing only where to get one version's file, whose SHA-512 isn't
    /// known yet.
    pub fn unhashed_only(key: &ModKey, id: &VersionId, fetch: Fetch) -> Self {
        let mut known = Self::default();
        known.unhashed.insert((key.clone(), id.clone()), fetch);
        known
    }

    /// The file of a pack version.
    pub fn pack_file(&self, id: &VersionId) -> Option<FileHash> {
        self.pack_files.get(id).copied()
    }

    /// What else is known about a pack version, once it's read.
    pub fn notes(&self, id: &VersionId) -> Option<&Notes> {
        self.notes.get(id)
    }

    /// Takes in what a pack version's file was read into, and looks up what it
    /// names. What its mods require that the pack doesn't have is fetched as
    /// well. A version that can't be read is no longer known, and is given
    /// back.
    #[expect(clippy::too_many_arguments, reason = "all of an update's context")]
    pub fn read_pack(
        &mut self,
        sources: &dyn Sources,
        store: &Store,
        spec: &Spec,
        key: &ModKey,
        id: &VersionId,
        read: Result<sunset_pack::Pack, sunset_pack::Error>,
        cancel: &Cancel,
    ) -> Result<Option<UnreadablePack>, UpdateError> {
        let versions = self.packs.get(key).ok_or(UpdateError::AskedAgain)?;
        let at = versions.iter().position(|v| v.id == *id).ok_or(UpdateError::AskedAgain)?;
        let read = match read {
            Ok(pack) => pack::look_up(sources, store, spec.game.side, pack)?,
            Err(sunset_pack::Error::Store(e)) => return Err(e.into()),
            Err(e) => Err(e.to_string()),
        };
        let read = match read {
            Ok(read) => read,
            Err(why) => {
                let version = self.packs.get_mut(key).ok_or(UpdateError::AskedAgain)?.remove(at);
                let pack = key.clone();
                return Ok(Some(UnreadablePack { pack, version: version.number, why }));
            }
        };
        for (hash, fetch) in read.fetch {
            self.files.entry(hash).or_insert(fetch);
        }
        for (at, fetch) in read.unhashed {
            self.unhashed.entry(at).or_insert(fetch);
        }
        self.waiting.extend(read.waiting.into_iter().map(|w| (id.clone(), w)));
        let has = |k: &ModKey| read.contents.mods.iter().any(|m| m.key == *k);
        let requires = read.contents.mods.iter().flat_map(|m| &m.version.requires);
        let queue = requires.filter(|r| !has(r)).map(|r| (r.clone(), self.loader)).collect();
        if let Some(version) = self.packs.get_mut(key).and_then(|v| v.get_mut(at)) {
            version.contents = Some(read.contents);
        }
        self.notes.insert(id.clone(), read.notes);
        self.fetch_mods(sources, store, spec, queue, cancel)?;
        Ok(None)
    }

    /// The files of the pack version `id` that wait for their SHA-512s, those
    /// turned off left out: they aren't installed.
    pub fn waiting(&self, id: &VersionId, disabled: &[String]) -> Vec<(ModKey, VersionId)> {
        let waiting =
            self.waiting.iter().filter(|(v, w)| v == id && !disabled.contains(&w.path.to_string()));
        waiting.map(|(_, w)| (w.key.clone(), w.id.clone())).collect()
    }

    /// Where to get a file, if it can be downloaded.
    pub fn file(&self, hash: &FileHash) -> Option<&Fetch> {
        self.files.get(hash)
    }

    /// Where to get the file of a version whose SHA-512 isn't known yet.
    pub fn unhashed(&self, key: &ModKey, id: &VersionId) -> Option<&Fetch> {
        self.unhashed.get(&(key.clone(), id.clone()))
    }

    /// Now that the file of a version is downloaded, its SHA-512 is known:
    /// a mod's, a pack's, or one a pack has.
    pub fn hashed(&mut self, key: &ModKey, id: &VersionId, hash: FileHash) {
        if let Some(fetch) = self.unhashed.remove(&(key.clone(), id.clone())) {
            self.files.entry(hash).or_insert(fetch);
        }
        if self.packs.get(key).is_some_and(|v| v.iter().any(|v| v.id == *id)) {
            self.pack_files.insert(id.clone(), hash);
        }
        let packs = self.packs.values_mut().flatten();
        let pack_mods = packs.filter_map(|v| v.contents.as_mut()).flat_map(|c| &mut c.mods);
        let pack_mods = pack_mods.filter(|m| m.key == *key).map(|m| &mut m.version);
        let versions = self.mods.get_mut(key).into_iter().flatten().chain(pack_mods);
        for version in versions.filter(|v| v.id == *id) {
            version.file = Some(hash);
        }
        let (now, still) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|(_, w)| w.key == *key && w.id == *id);
        self.waiting = still;
        for (pack_version, waiting) in now {
            let all = self.packs.values_mut().flatten().filter(|v| v.id == pack_version);
            for contents in all.filter_map(|v| v.contents.as_mut()) {
                contents.files.push(PackFile { path: waiting.path.clone(), hash });
            }
        }
    }

    /// The file of a version, the platform's or one a pack has.
    pub fn version_file(&self, key: &ModKey, id: &VersionId) -> Option<FileHash> {
        let packs = self.pack_mods().filter(|m| m.key == *key).map(|m| &m.version);
        self.mod_versions(key).iter().chain(packs).find(|v| v.id == *id)?.file
    }

    fn pack_mods(&self) -> impl Iterator<Item = &sunset_types::PackMod> {
        let read = self.packs.values().flatten().filter_map(|v| v.contents.as_ref());
        read.flat_map(|c| &c.mods)
    }

    /// What the jar with this hash says, now that it's in the store.
    pub fn read(&mut self, store: &Store, hash: &FileHash) -> Result<(), UpdateError> {
        let jar = match store.jar(hash) {
            Ok(jar) => jar,
            // A broken jar goes by what its platform says.
            Err(sunset_store::Error::Jar { .. }) => Jar::NoMetadata,
            Err(e) => return Err(e.into()),
        };
        let packs = self.packs.values_mut().flatten().filter_map(|v| v.contents.as_mut());
        let pack_mods = packs.flat_map(|c| &mut c.mods).map(|m| &mut m.version);
        let all = self.mods.values_mut().flatten().chain(pack_mods);
        for version in all.filter(|v| v.file.as_ref() == Some(hash)) {
            if let (Some(meta), true) = (jar.meta(), version.number.is_empty()) {
                version.number.clone_from(&meta.version);
            }
            version.jar = jar.clone();
        }
        Ok(())
    }

    /// Records where its file is, as [`known_version`] knows it.
    fn add(&mut self, store: &Store, remote: Remote, is_mod: bool) -> ModVersion {
        let key = remote.key.clone();
        let (version, fetch) = known_version(store, remote, is_mod);
        match version.file {
            Some(hash) => {
                self.files.insert(hash, fetch);
            }
            None => {
                self.unhashed.insert((key, version.id.clone()), fetch);
            }
        }
        version
    }
}

/// A platform's version as the store knows it, and where its file is. A file
/// known only by its SHA-1 is found in the store by it, if it was downloaded
/// before; a mod's jar says what it is, if it was read before.
pub(crate) fn known_version(store: &Store, remote: Remote, is_mod: bool) -> (ModVersion, Fetch) {
    let mut version = remote.version;
    if let (None, Checksum::Sha1(sha1)) = (version.file, remote.file.checksum) {
        version.file = store.by_sha1(&sha1);
    }
    if let (true, Some(hash)) = (is_mod, version.file) {
        version.jar = stored_jar(store, &hash);
        if let (Some(meta), true) = (version.jar.meta(), version.number.is_empty()) {
            version.number.clone_from(&meta.version);
        }
    }
    (version, remote.file.into())
}

/// What a jar in the store says. `Unread` if it isn't there, or is damaged: it's
/// downloaded again when needed.
pub(crate) fn stored_jar(store: &Store, hash: &FileHash) -> Jar {
    match store.jar(hash) {
        Ok(jar) => jar,
        Err(sunset_store::Error::Jar { .. }) => Jar::NoMetadata,
        Err(_) => Jar::Unread,
    }
}

/// How many projects are asked about at once. Modrinth allows 300 requests a
/// minute from each address.
const AT_ONCE: usize = 8;

/// Each project's versions, asking about several at once. The first failure
/// stops the rest.
fn versions_of(
    sources: &dyn Sources,
    asks: &[(ModKey, Option<Loader>)],
    since: Option<Timestamp>,
    cancel: &Cancel,
) -> Result<Vec<Vec<Remote>>, UpdateError> {
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let mut results: Vec<Option<Result<Option<Vec<Remote>>, sunset_net::Error>>> =
        (0..asks.len()).map(|_| None).collect();
    thread::scope(|scope| {
        let work = || {
            let mut done = Vec::new();
            while !failed.load(Ordering::Relaxed) && !cancel.is_cancelled() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((key, filter)) = asks.get(i) else { break };
                // A resource or shader pack's old file may still be for a new
                // game version: they are often given more.
                let since = since.filter(|_| filter.is_some());
                let result = sources.versions(key, *filter, since);
                failed.fetch_or(result.is_err(), Ordering::Relaxed);
                done.push((i, result));
            }
            done
        };
        let workers: Vec<_> = (0..AT_ONCE.min(asks.len())).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            let done = worker.join().unwrap_or_else(|panic| panic::resume_unwind(panic));
            for (i, result) in done {
                results[i] = Some(result);
            }
        }
    });
    if cancel.is_cancelled() {
        return Err(UpdateError::Cancelled);
    }
    let mut found = Vec::new();
    for result in results {
        // Absent only after a failure, which comes first or later.
        match result {
            Some(Ok(versions)) => found.push(versions.unwrap_or_default()),
            Some(Err(e)) => return Err(e.into()),
            None => {}
        }
    }
    match found.len() == asks.len() {
        true => Ok(found),
        false => Err(UpdateError::Cancelled),
    }
}

/// The game versions an instance may move to: dependencies of mods' versions for
/// others are never needed.
fn relevant(spec: &Spec, lock: Option<&Lock>, games: &[GameVersion]) -> BTreeSet<GameVersionId> {
    if spec.game.policy == GamePolicy::Exact {
        return spec.game.version.iter().cloned().collect();
    }
    let current = lock.and_then(|l| games.iter().position(|g| g.id == l.game.version));
    let newer = games.iter().take(current.map_or(games.len(), |i| i + 1));
    newer.map(|g| g.id.clone()).collect()
}

/// Whether CurseForge is asked about anything.
fn needs_curseforge(spec: &Spec, lock: Option<&Lock>) -> bool {
    let is = |key: &ModKey| matches!(key, ModKey::CurseForge(_));
    let named = spec.mods.iter().chain(&spec.resource_packs).chain(&spec.shader_packs);
    let mut keys: Vec<&ModKey> =
        named.map(|m| &m.key).chain(spec.pack.iter().map(|p| &p.key)).collect();
    if let Some(lock) = lock {
        keys.extend(lock.mods.iter().filter(|m| m.group == Group::User).map(|m| &m.key));
        keys.extend(lock.resource_packs.iter().chain(&lock.shader_packs).map(|c| &c.key));
    }
    keys.into_iter().any(is)
}

/// When the release before the oldest game version the instance may move to
/// came out. A mod's version from before then can't be for any of them, as
/// work on them hadn't started. `None` if any of it isn't known.
fn since(games: &[GameVersion], relevant: &BTreeSet<GameVersionId>) -> Option<Timestamp> {
    let oldest = games.iter().rposition(|g| relevant.contains(&g.id))?;
    let before = games[oldest + 1..].iter().find(|g| g.kind == VersionKind::Release)?;
    before.released
}

/// A jar of the user's, which is its own only version.
fn local(
    store: &Store,
    hash: &FileHash,
    file_name: Option<sunset_types::FileName>,
) -> Result<ModVersion, UpdateError> {
    let jar = match store.jar(hash) {
        Ok(jar) => jar,
        // A resource or shader pack, say.
        Err(sunset_store::Error::Jar { .. }) => Jar::NoMetadata,
        Err(e) => return Err(e.into()),
    };
    Ok(ModVersion {
        id: VersionId::from(hash.to_string()),
        number: jar.meta().map_or_else(String::new, |meta| meta.version.clone()),
        channel: Channel::Release,
        published: Timestamp::UNIX_EPOCH,
        game_versions: Vec::new(),
        // The store reads Fabric's metadata only.
        loaders: jar.meta().map_or_else(Vec::new, |_| vec![Loader::Fabric]),
        requires: Vec::new(),
        sides: Sides::default(),
        file: Some(*hash),
        file_name,
        manual_download: false,
        jar,
    })
}
