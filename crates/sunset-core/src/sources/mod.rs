// SPDX-License-Identifier: GPL-2.0-or-later
//! Where the launcher finds out what exists. Each platform is a module of its
//! own, behind [`Platform`](platform::Platform); [`Online`] asks them.

mod curseforge;
mod modrinth;
mod online;
mod platform;

use std::collections::BTreeMap;

use jiff::Timestamp;
use sunset_loader::{FabricVersions, LoaderError, Profile};
use sunset_mojang::{Entry, JavaIndex};
use sunset_net::{BatchError, Cancel, Checksum, Download, Error, Event};
use sunset_store::Store;
use sunset_types::{
    FileHash, FileName, GameVersion, GameVersionId, Loader, ModKey, ModVersion, PackVersion, Side,
    Source, VersionId,
};

pub use online::Online;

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

    /// Whether CurseForge can be asked: it needs an API key. Without one, it
    /// knows of no projects.
    fn curseforge(&self) -> bool;

    /// A project's versions, for `loader` if given. Those published before
    /// `since` may be left out. `None` if there is no such project, or its
    /// platform isn't asked.
    fn versions(
        &self,
        key: &ModKey,
        loader: Option<Loader>,
        since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error>;

    /// A project by its key, where a Modrinth project's slug does for its id.
    /// `None` if there is no such one.
    fn project(&self, key: &ModKey) -> Result<Option<Project>, Error>;

    /// A CurseForge project by the slug in its page's address, which is only
    /// unique for one kind; [`Kind::Other`] looks among all of them. `None` if
    /// there is no such one.
    fn project_by_slug(&self, slug: &str, kind: Kind) -> Result<Option<Project>, Error>;

    /// Those that still exist, of any project. Each comes with its project's
    /// key, which says what platform to ask.
    fn versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<Remote>, Error>;

    /// A pack's versions that the launcher can install. `None` if there is no
    /// such project, or its platform isn't asked.
    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error>;

    /// Those that still exist and the launcher can install, of any pack. Each
    /// comes with its pack's key, which says what platform to ask.
    fn pack_versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<RemotePack>, Error>;

    /// CurseForge's files that still exist, as a CurseForge pack names them,
    /// with what kind of project each is of.
    fn files_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<(Kind, Remote)>, Error>;

    /// The versions that files in `store` are, for those a platform has. Each
    /// platform is asked about what those before it don't have: Modrinth
    /// first, then CurseForge.
    fn versions_by_file(
        &self,
        store: &Store,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Remote>, Error>;

    /// Projects on one platform that match, best first. `None` if that
    /// platform isn't asked, or can't be searched.
    fn search(&self, on: Source, search: &Search) -> Result<Option<Found>, Error>;

    /// As [`download_all`].
    fn download(
        &self,
        downloads: &[Download],
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<(), BatchError>;
}

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub query: String,
    /// [`Kind::Other`] looks for every kind.
    pub kind: Kind,
    /// Only what runs on this loader, if given.
    pub loader: Option<Loader>,
    /// Only what has a version for this game version, if given.
    pub game: Option<GameVersionId>,
    /// How many at most.
    pub limit: u32,
}

/// What a search found on a platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// How many match, of which `hits` are the first.
    pub total: u64,
}

/// A project that a search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub project: Project,
    pub description: String,
    /// Empty if the platform doesn't say.
    pub author: String,
    pub downloads: u64,
}

/// A mod, pack, resource pack or shader pack on a platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub key: ModKey,
    /// The readable name in its page's address. Can change.
    pub slug: String,
    pub title: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mod,
    Modpack,
    ResourcePack,
    ShaderPack,
    /// A data pack, a plugin, a world, or something newer.
    Other,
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

/// Where a version's file is, and how to tell it's the right one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    /// `None` if only a person can download it, from `page`, as its author
    /// wishes.
    pub url: Option<String>,
    /// Where a person can download it, on the platform's site.
    pub page: Option<String>,
    pub name: FileName,
    pub size: u64,
    /// What it's checked by. Files are kept by their SHA-512, which is worked
    /// out once a file is downloaded if the platform gives only a SHA-1.
    pub checksum: Checksum,
}

impl RemoteFile {
    /// Its SHA-512, if the platform gives it.
    pub fn sha512(&self) -> Option<FileHash> {
        match self.checksum {
            Checksum::Sha512(hash) => Some(hash),
            Checksum::Sha1(_) => None,
        }
    }
}
