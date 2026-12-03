// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use jiff::Timestamp;
use sunset_loader::FabricVersions;
use sunset_modrinth::RemoteFile;
use sunset_net::Cancel;
use sunset_resolve::Catalog;
use sunset_store::Store;
use sunset_types::{
    Channel, FileHash, GamePolicy, GameVersion, GameVersionId, Jar, Loader, LoaderVersion, Lock,
    ModKey, ModVersion, PackVersion, Sides, Spec, VersionId,
};

use crate::{Remote, Sources, UpdateError};

/// What exists for one instance, as far as is known: what its platforms list, and
/// what the jars in the store say.
#[derive(Debug, Default)]
pub(crate) struct Known {
    games: Vec<GameVersion>,
    fabric: Option<FabricVersions>,
    mods: BTreeMap<ModKey, Vec<ModVersion>>,
    /// Where to download each file.
    files: HashMap<FileHash, RemoteFile>,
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

    fn pack_versions(&self, _: &ModKey) -> &[PackVersion] {
        &[]
    }
}

impl Known {
    /// Everything that `spec` and `lock` name, and what that depends on. Jars
    /// read before are known as read.
    pub fn fetch(
        sources: &dyn Sources,
        store: &Store,
        spec: &Spec,
        lock: Option<&Lock>,
        cancel: &Cancel,
    ) -> Result<Self, UpdateError> {
        if spec.pack.is_some() {
            return Err(UpdateError::NotYet("modpacks"));
        }
        let loader = spec.loader.as_ref().map(|l| l.kind);
        let mut known = Self { games: sources.game_versions()?, ..Self::default() };
        known.fabric = match loader {
            Some(Loader::Fabric) => Some(sources.fabric()?),
            Some(Loader::NeoForge) => return Err(UpdateError::NotYet("NeoForge")),
            None => None,
        };
        let relevant = relevant(spec, lock, &known.games);

        // A mod's versions are for the loader, resource and shader packs' for any.
        let mut queue = Vec::new();
        let content = spec.resource_packs.iter().chain(&spec.shader_packs).map(|m| &m.key);
        queue.extend(spec.mods.iter().map(|m| (m.key.clone(), loader)));
        queue.extend(content.map(|key| (key.clone(), None)));
        if let Some(lock) = lock {
            let content = lock.resource_packs.iter().chain(&lock.shader_packs);
            queue.extend(lock.mods.iter().map(|m| (m.key.clone(), loader)));
            queue.extend(content.map(|c| (c.key.clone(), None)));
        }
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
                if known.mods.contains_key(&key) || asks.iter().any(|(k, _)| *k == key) {
                    continue;
                }
                match &key {
                    ModKey::Modrinth(_) => asks.push((key, filter)),
                    ModKey::Local(hash) => {
                        let versions = match in_spec(&key) {
                            Some(m) => vec![local(store, hash, m.file_name.clone())?],
                            // It's gone, and nothing can depend on it.
                            None => Vec::new(),
                        };
                        known.mods.insert(key, versions);
                    }
                    ModKey::CurseForge(_) if in_spec(&key).is_some() => {
                        return Err(UpdateError::NotYet("CurseForge"));
                    }
                    ModKey::CurseForge(_) => {
                        known.mods.insert(key, Vec::new());
                    }
                }
            }
            let found = versions_of(sources, &asks, cancel)?;
            for ((key, filter), found) in asks.into_iter().zip(found) {
                let mut versions = Vec::new();
                for remote in found.into_iter().filter(|r| r.key == key) {
                    versions.push(known.add(store, remote, filter.is_some()));
                }
                // A dependency of one that may be chosen.
                let wanted = versions.iter().filter(|v| {
                    filter.is_some() && v.game_versions.iter().any(|g| relevant.contains(g))
                });
                queue.extend(wanted.flat_map(|v| &v.requires).map(|r| (r.clone(), filter)));
                known.mods.insert(key, versions);
            }
        }

        // Those the lock names that their platform no longer lists.
        let mut gone = Vec::new();
        if let Some(lock) = lock {
            let locked = lock.mods.iter().map(|m| (&m.key, &m.version_id));
            let content = lock.resource_packs.iter().chain(&lock.shader_packs);
            for (key, id) in locked.chain(content.map(|c| (&c.key, &c.version_id))) {
                let listed = known.mod_versions(key).iter().any(|v| Some(&v.id) == id.as_ref());
                if let (ModKey::Modrinth(_), Some(id), false) = (key, id, listed) {
                    gone.push(id.clone());
                }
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

    /// Where to get a file, if it can be downloaded.
    pub fn file(&self, hash: &FileHash) -> Option<&RemoteFile> {
        self.files.get(hash)
    }

    /// The file of a version.
    pub fn version_file(&self, key: &ModKey, id: &VersionId) -> Option<FileHash> {
        self.mod_versions(key).iter().find(|v| v.id == *id)?.file
    }

    /// What the jar with this hash says, now that it's in the store.
    pub fn read(&mut self, store: &Store, hash: &FileHash) -> Result<(), UpdateError> {
        let jar = match store.jar(hash) {
            Ok(jar) => jar,
            // A broken jar goes by what its platform says.
            Err(sunset_store::Error::Jar { .. }) => Jar::NoMetadata,
            Err(e) => return Err(e.into()),
        };
        let all = self.mods.values_mut().flatten();
        for version in all.filter(|v| v.file.as_ref() == Some(hash)) {
            version.jar = jar.clone();
        }
        Ok(())
    }

    /// Records where its file is, and for a mod what its jar says if it was
    /// read before.
    fn add(&mut self, store: &Store, remote: Remote, is_mod: bool) -> ModVersion {
        let mut version = remote.version;
        if let (true, Some(hash)) = (is_mod, version.file) {
            version.jar = match store.jar(&hash) {
                Ok(jar) => jar,
                Err(sunset_store::Error::Jar { .. }) => Jar::NoMetadata,
                // Not downloaded, or damaged: downloaded again when needed.
                Err(_) => Jar::Unread,
            };
            self.files.insert(hash, remote.file);
        } else if let Some(hash) = version.file {
            self.files.insert(hash, remote.file);
        }
        version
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
                let result = sources.versions(key, *filter);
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
