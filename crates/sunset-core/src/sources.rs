// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use sunset_curseforge::{self as curseforge, CurseForge, Key};
use sunset_loader::{Fabric, FabricVersions, LoaderError, Profile};
use sunset_modrinth::{Filter, Modrinth};
use sunset_mojang::{Entry, JavaIndex, Manifest, Mojang};
use sunset_net::{BatchError, Cancel, Checksum, Client, Download, Error, Event, download_all};
use sunset_types::{
    FileHash, FileName, GameVersion, GameVersionId, Loader, ModKey, ModVersion, PackVersion, Side,
    Source, VersionId,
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

    /// The versions that files are, for those a platform knows. Each version's
    /// file is the one asked about.
    fn versions_by_hash(&self, hashes: &[FileHash]) -> Result<BTreeMap<FileHash, Remote>, Error>;

    /// The versions on CurseForge that files with these fingerprints are
    /// ([`sunset_curseforge::fingerprint`]), for those it knows. Empty if
    /// CurseForge isn't asked.
    fn versions_by_fingerprint(&self, fingerprints: &[u32])
    -> Result<BTreeMap<u32, Remote>, Error>;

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

impl From<sunset_modrinth::RemoteFile> for RemoteFile {
    fn from(file: sunset_modrinth::RemoteFile) -> Self {
        Self {
            url: Some(file.url),
            page: None,
            name: file.name,
            size: file.size,
            checksum: Checksum::Sha512(file.hash),
        }
    }
}

impl From<sunset_curseforge::RemoteFile> for RemoteFile {
    fn from(file: sunset_curseforge::RemoteFile) -> Self {
        Self {
            url: file.url,
            page: Some(file.page),
            name: file.name,
            size: file.size,
            checksum: Checksum::Sha1(file.sha1),
        }
    }
}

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
        match (key, &self.curseforge) {
            (ModKey::Modrinth(id), _) => {
                // Modrinth gives them all at once.
                let found = self.modrinth.versions(id, &Filter { loader, games: Vec::new() })?;
                Ok(found.map(|list| list.into_iter().map(remote).collect()))
            }
            (ModKey::CurseForge(id), Some(curseforge)) => {
                let found = curseforge.versions(id, &curseforge::Filter { loader, since })?;
                Ok(found.map(|list| list.into_iter().map(curseforge_remote).collect()))
            }
            _ => Ok(None),
        }
    }

    fn project(&self, key: &ModKey) -> Result<Option<Project>, Error> {
        match (key, &self.curseforge) {
            (ModKey::Modrinth(id), _) => Ok(self.modrinth.project(id)?.map(modrinth_project)),
            (ModKey::CurseForge(id), Some(curseforge)) => {
                Ok(curseforge.project(id)?.map(curseforge_project))
            }
            _ => Ok(None),
        }
    }

    fn project_by_slug(&self, slug: &str, kind: Kind) -> Result<Option<Project>, Error> {
        let Some(curseforge) = &self.curseforge else { return Ok(None) };
        Ok(curseforge.project_by_slug(slug, curseforge_kind(kind))?.map(curseforge_project))
    }

    fn versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<Remote>, Error> {
        let of = |modrinth: bool| -> Vec<VersionId> {
            let ids = ids.iter().filter(|(key, _)| matches!(key, ModKey::Modrinth(_)) == modrinth);
            ids.map(|(_, id)| id.clone()).collect()
        };
        let (modrinth, curseforge) = (of(true), of(false));
        let mut found = Vec::new();
        if !modrinth.is_empty() {
            found.extend(self.modrinth.versions_by_id(&modrinth)?.into_iter().map(remote));
        }
        let wanted = |r: &Remote| ids.iter().any(|(key, id)| r.key == *key && r.version.id == *id);
        if let (false, Some(cf)) = (curseforge.is_empty(), &self.curseforge) {
            let all = cf.versions_by_id(&curseforge)?.into_iter().map(curseforge_remote);
            found.extend(all.filter(wanted));
        }
        Ok(found)
    }

    fn pack_versions(&self, key: &ModKey) -> Result<Option<Vec<RemotePack>>, Error> {
        match (key, &self.curseforge) {
            (ModKey::Modrinth(id), _) => {
                let found = self.modrinth.versions(id, &Filter::default())?;
                Ok(found.map(|list| list.into_iter().filter_map(remote_pack).collect()))
            }
            (ModKey::CurseForge(id), Some(curseforge)) => {
                let found = curseforge.versions(id, &curseforge::Filter::default())?;
                Ok(found.map(|list| list.into_iter().filter_map(curseforge_pack).collect()))
            }
            _ => Ok(None),
        }
    }

    fn pack_versions_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<RemotePack>, Error> {
        let of = |modrinth: bool| -> Vec<VersionId> {
            let ids = ids.iter().filter(|(key, _)| matches!(key, ModKey::Modrinth(_)) == modrinth);
            ids.map(|(_, id)| id.clone()).collect()
        };
        let (modrinth, curseforge) = (of(true), of(false));
        let mut found = Vec::new();
        if !modrinth.is_empty() {
            let all = self.modrinth.versions_by_id(&modrinth)?.into_iter();
            found.extend(all.filter_map(remote_pack));
        }
        if let (false, Some(cf)) = (curseforge.is_empty(), &self.curseforge) {
            found.extend(cf.versions_by_id(&curseforge)?.into_iter().filter_map(curseforge_pack));
        }
        let wanted =
            |r: &RemotePack| ids.iter().any(|(key, id)| r.key == *key && r.version.id == *id);
        Ok(found.into_iter().filter(wanted).collect())
    }

    fn files_by_id(&self, ids: &[(ModKey, VersionId)]) -> Result<Vec<(Kind, Remote)>, Error> {
        let Some(cf) = &self.curseforge else { return Ok(Vec::new()) };
        let ids: Vec<VersionId> = ids
            .iter()
            .filter(|(key, _)| matches!(key, ModKey::CurseForge(_)))
            .map(|(_, id)| id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let found = cf.versions_by_id(&ids)?.into_iter();
        Ok(found.map(|v| (kind(v.kind), curseforge_remote(v))).collect())
    }

    fn versions_by_hash(&self, hashes: &[FileHash]) -> Result<BTreeMap<FileHash, Remote>, Error> {
        let found = self.modrinth.versions_by_hash(hashes)?;
        Ok(found.into_iter().map(|(hash, v)| (hash, remote(v))).collect())
    }

    fn versions_by_fingerprint(
        &self,
        fingerprints: &[u32],
    ) -> Result<BTreeMap<u32, Remote>, Error> {
        let Some(cf) = &self.curseforge else { return Ok(BTreeMap::new()) };
        let found = cf.versions_by_fingerprint(fingerprints)?.into_iter();
        Ok(found.map(|(fingerprint, v)| (fingerprint, curseforge_remote(v))).collect())
    }

    fn search(&self, on: Source, search: &Search) -> Result<Option<Found>, Error> {
        let limit = search.limit;
        match (on, &self.curseforge) {
            (Source::Modrinth, _) => {
                let found = self.modrinth.search(&sunset_modrinth::Search {
                    query: search.query.clone(),
                    kind: modrinth_kind(search.kind),
                    loader: search.loader,
                    game: search.game.clone(),
                    offset: 0,
                    limit,
                })?;
                let hits = found.hits.into_iter().map(|hit| Hit {
                    project: Project {
                        key: hit.key,
                        slug: hit.slug,
                        title: hit.title,
                        kind: modrinth_project_kind(hit.kind),
                    },
                    description: hit.description,
                    author: hit.author,
                    downloads: hit.downloads,
                });
                Ok(Some(Found { hits: hits.collect(), total: found.total }))
            }
            (Source::CurseForge, Some(curseforge)) => {
                let found = curseforge.search(&curseforge::Search {
                    query: search.query.clone(),
                    kind: curseforge_kind(search.kind),
                    loader: search.loader,
                    game: search.game.clone(),
                    offset: 0,
                    limit,
                })?;
                let hits = found.hits.into_iter().map(|hit| Hit {
                    description: hit.project.description.clone(),
                    project: curseforge_project(hit.project),
                    author: hit.author,
                    downloads: hit.downloads,
                });
                Ok(Some(Found { hits: hits.collect(), total: found.total }))
            }
            _ => Ok(None),
        }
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
    Some(RemotePack { version: v.pack()?, key: v.project, file: v.file.into() })
}

fn remote(v: sunset_modrinth::Version) -> Remote {
    Remote { key: v.project, version: v.version, file: v.file.into() }
}

fn curseforge_pack(v: curseforge::Version) -> Option<RemotePack> {
    Some(RemotePack { version: v.pack()?, key: v.project, file: v.file.into() })
}

/// A mod's version number is its jar's. A resource or shader pack has none, so
/// it goes by what its author called the file.
fn curseforge_remote(v: curseforge::Version) -> Remote {
    let mut version = v.version;
    if version.loaders.is_empty() && version.number.is_empty() {
        version.number = v.title;
    }
    Remote { key: v.project, version, file: v.file.into() }
}

fn modrinth_project(p: sunset_modrinth::Project) -> Project {
    let kind = modrinth_project_kind(p.kind);
    Project { key: p.key, slug: p.slug, title: p.title, kind }
}

fn modrinth_project_kind(kind: sunset_modrinth::Kind) -> Kind {
    use sunset_modrinth::Kind as K;
    match kind {
        K::Mod => Kind::Mod,
        K::Modpack => Kind::Modpack,
        K::ResourcePack => Kind::ResourcePack,
        K::ShaderPack => Kind::ShaderPack,
        K::Other => Kind::Other,
    }
}

fn modrinth_kind(kind: Kind) -> sunset_modrinth::Kind {
    use sunset_modrinth::Kind as K;
    match kind {
        Kind::Mod => K::Mod,
        Kind::Modpack => K::Modpack,
        Kind::ResourcePack => K::ResourcePack,
        Kind::ShaderPack => K::ShaderPack,
        Kind::Other => K::Other,
    }
}

fn curseforge_kind(kind: Kind) -> curseforge::Kind {
    use curseforge::Kind as K;
    match kind {
        Kind::Mod => K::Mod,
        Kind::Modpack => K::Modpack,
        Kind::ResourcePack => K::ResourcePack,
        Kind::ShaderPack => K::ShaderPack,
        Kind::Other => K::Other,
    }
}

fn curseforge_project(p: curseforge::Project) -> Project {
    Project { key: p.key, slug: p.slug, title: p.title, kind: kind(p.kind) }
}

fn kind(kind: curseforge::Kind) -> Kind {
    use curseforge::Kind as K;
    match kind {
        K::Mod => Kind::Mod,
        K::Modpack => Kind::Modpack,
        K::ResourcePack => Kind::ResourcePack,
        K::ShaderPack => Kind::ShaderPack,
        K::Other => Kind::Other,
    }
}
