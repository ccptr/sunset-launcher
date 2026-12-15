// SPDX-License-Identifier: GPL-2.0-or-later
//! Modrinth, which knows files by their SHA-512s.

use std::collections::BTreeMap;

use jiff::Timestamp;
use sunset_modrinth::{self as modrinth, Filter, Modrinth};
use sunset_net::{Checksum, Error};
use sunset_store::Store;
use sunset_types::{FileHash, Loader, Source, VersionId};

use super::platform::Platform;
use super::{Found, Hit, Kind, Project, Remote, RemoteFile, RemotePack, Search};

impl Platform for Modrinth {
    fn source(&self) -> Source {
        Source::Modrinth
    }

    /// It gives them all at once.
    fn versions(
        &self,
        project: &str,
        loader: Option<Loader>,
        _since: Option<Timestamp>,
    ) -> Result<Option<Vec<Remote>>, Error> {
        let found = Modrinth::versions(self, project, &Filter { loader, games: Vec::new() })?;
        Ok(found.map(|list| list.into_iter().map(remote).collect()))
    }

    fn pack_versions(&self, project: &str) -> Result<Option<Vec<RemotePack>>, Error> {
        let found = Modrinth::versions(self, project, &Filter::default())?;
        Ok(found.map(|list| list.into_iter().filter_map(remote_pack).collect()))
    }

    fn project(&self, id: &str) -> Result<Option<Project>, Error> {
        Ok(Modrinth::project(self, id)?.map(project))
    }

    fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Remote>, Error> {
        Ok(Modrinth::versions_by_id(self, ids)?.into_iter().map(remote).collect())
    }

    fn pack_versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<RemotePack>, Error> {
        Ok(Modrinth::versions_by_id(self, ids)?.into_iter().filter_map(remote_pack).collect())
    }

    fn versions_by_file(
        &self,
        _store: &Store,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Remote>, Error> {
        let found = self.versions_by_hash(hashes)?;
        Ok(found.into_iter().map(|(hash, v)| (hash, remote(v))).collect())
    }

    fn search(&self, search: &Search) -> Result<Found, Error> {
        let found = Modrinth::search(self, &modrinth::Search {
            query: search.query.clone(),
            kind: to_kind(search.kind),
            loader: search.loader,
            game: search.game.clone(),
            offset: 0,
            limit: search.limit,
        })?;
        let hits = found.hits.into_iter().map(|hit| Hit {
            project: Project {
                key: hit.key,
                slug: hit.slug,
                title: hit.title,
                kind: kind(hit.kind),
            },
            description: hit.description,
            author: hit.author,
            downloads: hit.downloads,
        });
        Ok(Found { hits: hits.collect(), total: found.total })
    }
}

impl From<modrinth::RemoteFile> for RemoteFile {
    fn from(file: modrinth::RemoteFile) -> Self {
        Self {
            url: Some(file.url),
            page: None,
            name: file.name,
            size: file.size,
            checksum: Checksum::Sha512(file.hash),
        }
    }
}

fn remote(v: modrinth::Version) -> Remote {
    Remote { key: v.project, version: v.version, file: v.file.into() }
}

fn remote_pack(v: modrinth::Version) -> Option<RemotePack> {
    Some(RemotePack { version: v.pack()?, key: v.project, file: v.file.into() })
}

fn project(p: modrinth::Project) -> Project {
    Project { key: p.key, slug: p.slug, title: p.title, kind: kind(p.kind) }
}

fn kind(kind: modrinth::Kind) -> Kind {
    use modrinth::Kind as K;
    match kind {
        K::Mod => Kind::Mod,
        K::Modpack => Kind::Modpack,
        K::ResourcePack => Kind::ResourcePack,
        K::ShaderPack => Kind::ShaderPack,
        K::Other => Kind::Other,
    }
}

fn to_kind(kind: Kind) -> modrinth::Kind {
    use modrinth::Kind as K;
    match kind {
        Kind::Mod => K::Mod,
        Kind::Modpack => K::Modpack,
        Kind::ResourcePack => K::ResourcePack,
        Kind::ShaderPack => K::ShaderPack,
        Kind::Other => K::Other,
    }
}
