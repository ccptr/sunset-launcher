// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeMap;
use std::path::PathBuf;

use sunset_loader::{Fabric, FabricVersions, LoaderError, Profile};
use sunset_modrinth::{Filter, Modrinth, Project, RemoteFile};
use sunset_mojang::{Entry, JavaIndex, Manifest, Mojang};
use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};
use sunset_types::{
    FileHash, FileName, GameVersion, GameVersionId, Loader, ModKey, ModVersion, PackVersion, Side,
    VersionId,
};

use crate::meta::Meta;

/// Where updates and launches find out what exists, and updates get files from.
/// [`Online`] asks the platforms; tests make up their own.
pub trait Sources: Send + Sync {
    /// Those the launcher can start, newest first. Always asked: an update
    /// isn't made from what was known before.
    fn game_versions(&self) -> Result<Vec<GameVersion>, Error>;

    /// What Mojang lists for a version, for launching it. `None` if it lists no
    /// such version.
    fn game(&self, id: &GameVersionId) -> Result<Option<Entry>, Error>;

    /// The Java runtimes Mojang provides.
    fn java(&self) -> Result<JavaIndex, Error>;

    /// What a Fabric loader changes about a game version, on one side. `None`
    /// if there is no such version of either.
    fn fabric_profile(
        &self,
        game: &GameVersionId,
        loader: &str,
        side: Side,
    ) -> Result<Option<Profile>, LoaderError>;

    fn fabric(&self) -> Result<FabricVersions, Error>;

    /// A project's versions, for `loader` if given. `None` if there is no such
    /// project, or its platform isn't asked.
    fn versions(&self, key: &ModKey, loader: Option<Loader>) -> Result<Option<Vec<Remote>>, Error>;

    /// A Modrinth project, by its id or slug. `None` if there is no such one.
    fn project(&self, id_or_slug: &str) -> Result<Option<Project>, Error>;

    /// Those that still exist, of any project.
    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error>;

    /// A pack's versions that the launcher can install. `None` if there is no
    /// such project, or its platform isn't asked.
    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error>;

    /// Those that still exist and the launcher can install, of any pack.
    fn pack_versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<RemotePack>, Error>;

    /// The versions that files are, for those a platform knows. Each version's
    /// file is the one asked about.
    fn versions_by_hash(&self, hashes: &[FileHash]) -> Result<BTreeMap<FileHash, Remote>, Error>;

    /// As [`download_all`].
    fn download(
        &self,
        downloads: &[Download],
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<(), BatchError>;
}

/// A version of a mod, resource pack or shader pack, and where its file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub key: ModKey,
    pub version: ModVersion,
    pub file: RemoteFile,
}

/// A version of a pack, still unread, and where its file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePack {
    pub key: ModKey,
    pub version: PackVersion,
    pub file: RemoteFile,
}

/// Mojang, Fabric and Modrinth. What launching needs from them is kept, for
/// when they can't be reached.
#[derive(Debug, Clone)]
pub struct Online {
    net: Client,
    mojang: Mojang,
    fabric: Fabric,
    modrinth: Modrinth,
    meta: Meta,
}

const MANIFEST: &str = "mojang/version_manifest_v2.json";
const JAVA: &str = "mojang/java-runtimes.json";

impl Online {
    /// Keeping copies in `meta`.
    pub fn new(net: Client, meta: PathBuf) -> Self {
        Self {
            mojang: Mojang::new(net.clone()),
            fabric: Fabric::new(net.clone()),
            modrinth: Modrinth::new(net.clone()),
            net,
            meta: Meta::new(meta),
        }
    }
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

    fn versions(&self, key: &ModKey, loader: Option<Loader>) -> Result<Option<Vec<Remote>>, Error> {
        let ModKey::Modrinth(id) = key else { return Ok(None) };
        let found = self.modrinth.versions(id, &Filter { loader, games: Vec::new() })?;
        Ok(found.map(|list| list.into_iter().map(remote).collect()))
    }

    fn project(&self, id_or_slug: &str) -> Result<Option<Project>, Error> {
        self.modrinth.project(id_or_slug)
    }

    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error> {
        Ok(self.modrinth.versions_by_id(ids)?.into_iter().map(remote).collect())
    }

    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error> {
        let ModKey::Modrinth(id) = key else { return Ok(None) };
        let found = self.modrinth.versions(id, &Filter::default())?;
        Ok(found.map(|list| list.into_iter().filter_map(remote_pack).collect()))
    }

    fn pack_versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<RemotePack>, Error> {
        Ok(self.modrinth.versions_by_id(ids)?.into_iter().filter_map(remote_pack).collect())
    }

    fn versions_by_hash(&self, hashes: &[FileHash]) -> Result<BTreeMap<FileHash, Remote>, Error> {
        let found = self.modrinth.versions_by_hash(hashes)?;
        Ok(found.into_iter().map(|(hash, v)| (hash, remote(v))).collect())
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

fn remote_pack(v: sunset_modrinth::Version) -> Option<RemotePack> {
    Some(RemotePack { version: v.pack()?, key: v.project, file: v.file })
}

fn remote(v: sunset_modrinth::Version) -> Remote {
    Remote { key: v.project, version: v.version, file: v.file }
}
