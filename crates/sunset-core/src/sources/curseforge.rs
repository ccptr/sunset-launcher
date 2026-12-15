// SPDX-License-Identifier: GPL-2.0-or-later
//! CurseForge, which knows files by their fingerprints, and alone has packs
//! that name files by id.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;

use jiff::Timestamp;
use sunset_curseforge::{self as curseforge, CurseForge, Filter};
use sunset_net::{Checksum, Error};
use sunset_store::Store;
use sunset_types::{FileHash, Loader, Source, VersionId};

use super::platform::Platform;
use super::{Found, Hit, Kind, Project, Remote, RemoteFile, RemotePack, Search};

impl Platform for CurseForge {
    fn source(&self) -> Source {
        Source::CurseForge
    }

    fn versions(
        &self,
        project: &str,
        loader: Option<Loader>,
        since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error> {
        let found = CurseForge::versions(self, project, &Filter { loader, since })?;
        Ok(found.map(|list| list.into_iter().map(remote).collect()))
    }

    fn pack_versions(&self, project: &str) -> Result<Option<Vec<RemotePack>>, Error> {
        let found = CurseForge::versions(self, project, &Filter::default())?;
        Ok(found.map(|list| list.into_iter().filter_map(remote_pack).collect()))
    }

    fn project(&self, id: &str) -> Result<Option<Project>, Error> {
        Ok(CurseForge::project(self, id)?.map(project))
    }

    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error> {
        Ok(CurseForge::versions_by_id(self, ids)?.into_iter().map(remote).collect())
    }

    fn pack_versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<RemotePack>, Error> {
        Ok(CurseForge::versions_by_id(self, ids)?.into_iter().filter_map(remote_pack).collect())
    }

    /// By their fingerprints. Those that can't be read aren't asked about.
    fn versions_by_file(
        &self,
        store: &Store,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Remote>, Error> {
        let prints: Vec<(FileHash, u32)> =
            hashes.iter().filter_map(|h| Some((*h, fingerprint(store, h)?))).collect();
        if prints.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ask: Vec<u32> = prints.iter().map(|(_, print)| *print).collect();
        let found = self.versions_by_fingerprint(&ask)?;
        let found = prints.into_iter().filter_map(|(hash, print)| Some((hash, found.get(&print)?)));
        Ok(found.map(|(hash, v)| (hash, remote(v.clone()))).collect())
    }

    fn search(&self, search: &Search) -> Result<Found, Error> {
        let found = CurseForge::search(self, &curseforge::Search {
            query: search.query.clone(),
            kind: to_kind(search.kind),
            loader: search.loader,
            game: search.game.clone(),
            offset: 0,
            limit: search.limit,
        })?;
        let hits = found.hits.into_iter().map(|hit| Hit {
            description: hit.project.description.clone(),
            project: project(hit.project),
            author: hit.author,
            downloads: hit.downloads,
        });
        Ok(Found { hits: hits.collect(), total: found.total })
    }
}

/// A project by the slug in its page's address, which is only unique for one
/// kind.
pub(super) fn project_by_slug(
    curseforge: &CurseForge,
    slug: &str,
    of: Kind,
) -> Result<Option<Project>, Error> {
    Ok(curseforge.project_by_slug(slug, to_kind(of))?.map(project))
}

/// Files that still exist, as a CurseForge pack names them, with what kind of
/// project each is of.
pub(super) fn files_by_id(
    curseforge: &CurseForge,
    ids: &[VersionId],
) -> Result<Vec<(Kind, Remote)>, Error> {
    let found = curseforge.versions_by_id(ids)?.into_iter();
    Ok(found.map(|v| (kind(v.kind), remote(v))).collect())
}

/// Fingerprints are worked out once for each file in the store.
const FINGERPRINTS: &str = "curseforge-fingerprints";
const FINGERPRINT_FORMAT: u32 = 1;

/// A file in the store's fingerprint. `None` if it can't be read.
fn fingerprint(store: &Store, hash: &FileHash) -> Option<u32> {
    if let Some(kept) = store.derived(FINGERPRINTS, hash, FINGERPRINT_FORMAT) {
        return Some(kept);
    }
    let file = File::open(store.path(hash)).ok()?;
    let fingerprint = curseforge::fingerprint(BufReader::new(file)).ok()?;
    store.keep_derived(FINGERPRINTS, hash, FINGERPRINT_FORMAT, &fingerprint);
    Some(fingerprint)
}

impl From<curseforge::RemoteFile> for RemoteFile {
    fn from(file: curseforge::RemoteFile) -> Self {
        Self {
            url: file.url,
            page: Some(file.page),
            name: file.name,
            size: file.size,
            checksum: Checksum::Sha1(file.sha1),
        }
    }
}

/// A mod's version number is its jar's. A resource or shader pack has none, so
/// it goes by what its author called the file.
fn remote(v: curseforge::Version) -> Remote {
    let mut version = v.version;
    if version.loaders.is_empty() && version.number.is_empty() {
        version.number = v.title;
    }
    Remote { key: v.project, version, file: v.file.into() }
}

fn remote_pack(v: curseforge::Version) -> Option<RemotePack> {
    Some(RemotePack { version: v.pack()?, key: v.project, file: v.file.into() })
}

fn project(p: curseforge::Project) -> Project {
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

fn to_kind(kind: Kind) -> curseforge::Kind {
    use curseforge::Kind as K;
    match kind {
        Kind::Mod => K::Mod,
        Kind::Modpack => K::Modpack,
        Kind::ResourcePack => K::ResourcePack,
        Kind::ShaderPack => K::ShaderPack,
        Kind::Other => K::Other,
    }
}
