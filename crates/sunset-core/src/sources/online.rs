// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use sunset_curseforge::{CurseForge, Key};
use sunset_loader::{Fabric, FabricVersions, LoaderError, Profile};
use sunset_modrinth::Modrinth;
use sunset_mojang::{Entry, JavaIndex, Manifest, Mojang};
use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};
use sunset_store::Store;
use sunset_types::{
    FileHash, FileName, GameVersion, GameVersionId, Loader, ModKey, Side, Source, VersionId,
};

use super::platform::Platform;
use super::{Found, Kind, Project, Remote, RemotePack, Search, Sources, curseforge};
use crate::meta::Meta;

/// Mojang, Fabric, Modrinth and CurseForge. What launching needs from them is
/// kept, for when they can't be reached.
#[derive(Debug, Clone)]
pub struct Online {
    net: Client,
    mojang: Mojang,
    fabric: Fabric,
    modrinth: Modrinth,
    /// `None` without an API key.
    curseforge: Option<CurseForge>,
    meta: Meta,
}

const MANIFEST: &str = "mojang/version_manifest_v2.json";
const JAVA: &str = "mojang/java-runtimes.json";

impl Online {
    /// Keeping copies in `meta`. CurseForge is only asked with a key.
    pub fn new(net: Client, meta: PathBuf, key: Option<Key>) -> Self {
        Self {
            mojang: Mojang::new(net.clone()),
            fabric: Fabric::new(net.clone()),
            modrinth: Modrinth::new(net.clone()),
            curseforge: key.map(|key| CurseForge::new(net.clone(), key)),
            net,
            meta: Meta::new(meta),
        }
    }

    /// The platforms that are asked, in the order a file is looked for.
    fn platforms(&self) -> impl Iterator<Item = &dyn Platform> {
        let modrinth: &dyn Platform = &self.modrinth;
        let curseforge = self.curseforge.as_ref().map(|c| c as &dyn Platform);
        [Some(modrinth), curseforge].into_iter().flatten()
    }

    fn platform(&self, source: Source) -> Option<&dyn Platform> {
        self.platforms().find(|p| p.source() == source)
    }

    /// The platform that has a project, if it's asked, and the project's id
    /// there.
    fn of<'k>(&self, key: &'k ModKey) -> Option<(&dyn Platform, &'k str)> {
        let id = match key {
            ModKey::Modrinth(id) | ModKey::CurseForge(id) => id,
            ModKey::Local(_) => return None,
        };
        Some((self.platform(key.source())?, id))
    }

    /// Asks each platform about the versions of its own projects.
    fn by_id<T>(
        &self,
        ids: &[(ModKey, VersionId)],
        ask: impl Fn(&dyn Platform, &[VersionId]) -> Result<Vec<T>, Error>,
    ) -> Result<Vec<T>, Error> {
        let mut found = Vec::new();
        for platform in self.platforms() {
            let ids: Vec<VersionId> = ids
                .iter()
                .filter(|(key, _)| key.source() == platform.source())
                .map(|(_, id)| id.clone())
                .collect();
            if !ids.is_empty() {
                found.extend(ask(platform, &ids)?);
            }
        }
        Ok(found)
    }
}

/// A version's id says nothing of its project on every platform, so another
/// project's might come back.
fn asked(ids: &[(ModKey, VersionId)], key: &ModKey, id: &VersionId) -> bool {
    ids.iter().any(|(k, i)| k == key && i == id)
}

impl Sources for Online {
    fn game_versions(&self) -> Result<Vec<GameVersion>, Error> {
        let manifest = self.mojang.manifest()?;
        self.meta.keep(MANIFEST, &manifest);
        Ok(manifest.game_versions())
    }

    fn game(&self, id: &GameVersionId) -> Result<Option<Entry>, Error> {
        let manifest: Manifest = self.meta.fresh(MANIFEST, || self.mojang.manifest())?;
        Ok(manifest.get(id).cloned())
    }

    fn java(&self) -> Result<JavaIndex, Error> {
        self.meta.fresh(JAVA, || self.mojang.java())
    }

    /// It stays the same for the same versions, so it's only asked for once.
    fn fabric_profile(
        &self,
        game: &GameVersionId,
        loader: &str,
        side: Side,
    ) -> Result<Option<Profile>, LoaderError> {
        // Nothing else is put in a path.
        if [game.as_str(), loader].iter().any(|s| s.parse::<FileName>().is_err()) {
            return Ok(None);
        }
        let name = match side {
            Side::Client => format!("fabric/{game}/{loader}.json"),
            Side::Server => format!("fabric/{game}/{loader}-server.json"),
        };
        self.meta.lasting(&name, || self.fabric.profile(game, loader, side))
    }

    fn fabric(&self) -> Result<FabricVersions, Error> {
        self.fabric.versions()
    }

    fn curseforge(&self) -> bool {
        self.curseforge.is_some()
    }

    fn versions(
        &self,
        key: &ModKey,
        loader: Option<Loader>,
        since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error> {
        let Some((platform, id)) = self.of(key) else { return Ok(None) };
        platform.versions(id, loader, since)
    }

    fn project(&self, key: &ModKey) -> Result<Option<Project>, Error> {
        let Some((platform, id)) = self.of(key) else { return Ok(None) };
        platform.project(id)
    }

    fn project_by_slug(&self, slug: &str, kind: Kind) -> Result<Option<Project>, Error> {
        let Some(cf) = &self.curseforge else { return Ok(None) };
        curseforge::project_by_slug(cf, slug, kind)
    }

    fn versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<Remote>, Error> {
        let found = self.by_id(ids, |platform, of| platform.versions_by_id(of))?;
        Ok(found.into_iter().filter(|r| asked(ids, &r.key, &r.version.id)).collect())
    }

    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error> {
        let Some((platform, id)) = self.of(key) else { return Ok(None) };
        platform.pack_versions(id)
    }

    fn pack_versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<RemotePack>, Error> {
        let found = self.by_id(ids, |platform, of| platform.pack_versions_by_id(of))?;
        Ok(found.into_iter().filter(|r| asked(ids, &r.key, &r.version.id)).collect())
    }

    fn files_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<(Kind, Remote)>, Error> {
        let Some(cf) = &self.curseforge else { return Ok(Vec::new()) };
        let ids: Vec<VersionId> = ids
            .iter()
            .filter(|(key, _)| key.source() == Source::CurseForge)
            .map(|(_, id)| id.clone())
            .collect();
        match ids.is_empty() {
            true => Ok(Vec::new()),
            false => curseforge::files_by_id(cf, &ids),
        }
    }

    fn versions_by_file(
        &self,
        store: &Store,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Remote>, Error> {
        let mut found = BTreeMap::new();
        for platform in self.platforms() {
            let rest: Vec<FileHash> =
                hashes.iter().filter(|h| !found.contains_key(*h)).copied().collect();
            if rest.is_empty() {
                break;
            }
            found.extend(platform.versions_by_file(store, &rest)?);
        }
        Ok(found)
    }

    fn search(&self, on: Source, search: &Search) -> Result<Option<Found>, Error> {
        self.platform(on).map(|platform| platform.search(search)).transpose()
    }

    fn download(
        &self,
        downloads: &[Download],
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<(), BatchError> {
        download_all(&self.net, downloads, cancel, on_event).map(drop)
    }
}
