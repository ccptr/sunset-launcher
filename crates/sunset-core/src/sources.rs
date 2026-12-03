// SPDX-License-Identifier: GPL-2.0-or-later
use sunset_loader::{Fabric, FabricVersions};
use sunset_modrinth::{Filter, Modrinth, RemoteFile};
use sunset_mojang::Mojang;
use sunset_net::{BatchError, Cancel, Client, Download, Error, Event, download_all};
use sunset_types::{GameVersion, Loader, ModKey, ModVersion, VersionId};

/// Where updates find out what exists, and get files from. [`Online`] asks the
/// platforms; tests make up their own.
pub trait Sources: Send + Sync {
    /// Those the launcher can start, newest first.
    fn game_versions(&self) -> Result<Vec<GameVersion>, Error>;

    fn fabric(&self) -> Result<FabricVersions, Error>;

    /// A project's versions, for `loader` if given. `None` if there is no such
    /// project, or its platform isn't asked.
    fn versions(&self, key: &ModKey, loader: Option<Loader>) -> Result<Option<Vec<Remote>>, Error>;

    /// Those that still exist, of any project.
    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error>;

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

/// Mojang, Fabric and Modrinth.
#[derive(Debug, Clone)]
pub struct Online {
    net: Client,
    mojang: Mojang,
    fabric: Fabric,
    modrinth: Modrinth,
}

impl Online {
    pub fn new(net: Client) -> Self {
        Self {
            mojang: Mojang::new(net.clone()),
            fabric: Fabric::new(net.clone()),
            modrinth: Modrinth::new(net.clone()),
            net,
        }
    }
}

impl Sources for Online {
    fn game_versions(&self) -> Result<Vec<GameVersion>, Error> {
        Ok(self.mojang.manifest()?.game_versions())
    }

    fn fabric(&self) -> Result<FabricVersions, Error> {
        self.fabric.versions()
    }

    fn versions(&self, key: &ModKey, loader: Option<Loader>) -> Result<Option<Vec<Remote>>, Error> {
        let ModKey::Modrinth(id) = key else { return Ok(None) };
        let found = self.modrinth.versions(id, &Filter { loader, games: Vec::new() })?;
        Ok(found.map(|list| list.into_iter().map(remote).collect()))
    }

    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error> {
        Ok(self.modrinth.versions_by_id(ids)?.into_iter().map(remote).collect())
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

fn remote(v: sunset_modrinth::Version) -> Remote {
    Remote { key: v.project, version: v.version, file: v.file }
}
