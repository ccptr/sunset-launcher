// SPDX-License-Identifier: GPL-2.0-or-later
//! Modrinth API v2: looking up projects and versions, and searching. Reading
//! only, without an account.

mod raw;

use std::collections::{BTreeMap, HashMap};

use serde::de::DeserializeOwned;
use serde_json::json;
use sunset_net::{Checksum, Client, Download, Error, encode};
use sunset_types::{
    FileHash, FileName, GameVersionId, Loader, ModKey, ModVersion, PackVersion, VersionId,
};

pub use raw::{Kind, Project, SearchHit, SearchResults};

const API: &str = "https://api.modrinth.com/v2";
/// Ids in one request, which go in its URL.
const IDS_AT_ONCE: usize = 100;
/// Hashes in one request, which go in its body.
const HASHES_AT_ONCE: usize = 500;

/// Modrinth's API. Every lookup is by project id or slug; only ids are stable.
#[derive(Debug, Clone)]
pub struct Modrinth {
    net: Client,
    base: String,
}

/// Which of a project's versions to list. Empty lists everything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Left empty for resource and shader packs, which have other loaders.
    pub loader: Option<Loader>,
    pub games: Vec<GameVersionId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub query: String,
    /// `Other` searches everything.
    pub kind: Kind,
    pub loader: Option<Loader>,
    pub game: Option<GameVersionId>,
    pub offset: u32,
    /// Modrinth gives 100 at most.
    pub limit: u32,
}

/// A version of a mod, pack, resource pack or shader pack, and its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub project: ModKey,
    pub title: String,
    pub version: ModVersion,
    pub file: RemoteFile,
    /// It only runs on loaders the launcher doesn't know.
    foreign: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub url: String,
    pub name: FileName,
    pub size: u64,
    pub hash: FileHash,
}

impl RemoteFile {
    pub fn download(&self, to: std::path::PathBuf) -> Download {
        Download {
            urls: vec![self.url.clone()],
            to,
            checksum: Some(Checksum::Sha512(self.hash)),
            size: Some(self.size),
        }
    }
}

impl Version {
    /// As a version of a pack, still without its contents. `None` if it needs
    /// a loader the launcher doesn't know (a pack without loaders is vanilla)
    /// or isn't a `.mrpack`.
    pub fn pack(&self) -> Option<PackVersion> {
        let v = &self.version;
        let usable = !self.foreign && self.file.name.as_str().ends_with(".mrpack");
        usable.then(|| PackVersion {
            id: v.id.clone(),
            number: v.number.clone(),
            channel: v.channel,
            published: v.published,
            game_versions: v.game_versions.clone(),
            loaders: v.loaders.clone(),
            manual_download: false,
            contents: None,
        })
    }
}

impl Modrinth {
    pub fn new(net: Client) -> Self {
        Self::with_base(net, API)
    }

    /// With the API somewhere else, such as Modrinth's staging server.
    pub fn with_base(net: Client, base: &str) -> Self {
        Self { net, base: base.to_owned() }
    }

    /// `None` if there is no such project.
    pub fn project(&self, id_or_slug: &str) -> Result<Option<Project>, Error> {
        if !is_project_id(id_or_slug) {
            return Ok(None);
        }
        self.get_or_none(&format!("{}/project/{}", self.base, encode(id_or_slug)))
    }

    /// Those that exist, in any order.
    pub fn projects(&self, ids_or_slugs: &[&str]) -> Result<Vec<Project>, Error> {
        self.by_ids("projects", ids_or_slugs.iter().filter(|id| is_project_id(id)).collect())
    }

    /// A project's versions, in any order. `None` if there is no such project.
    pub fn versions(
        &self,
        id_or_slug: &str,
        filter: &Filter,
    ) -> Result<Option<Vec<Version>>, Error> {
        if !is_project_id(id_or_slug) {
            return Ok(None);
        }
        let mut url =
            format!("{}/project/{}/version?include_changelog=false", self.base, encode(id_or_slug));
        if let Some(loader) = filter.loader {
            url += &format!("&loaders={}", encode(&json!([raw::loader_name(loader)]).to_string()));
        }
        if !filter.games.is_empty() {
            let games: Vec<String> = filter.games.iter().map(raw::game_to_modrinth).collect();
            url += &format!("&game_versions={}", encode(&json!(games).to_string()));
        }
        let versions: Option<Vec<raw::Version>> = self.get_or_none(&url)?;
        Ok(versions.map(|list| list.into_iter().filter_map(|v| v.read(None)).collect()))
    }

    /// Those that exist, in any order.
    pub fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Version>, Error> {
        let versions: Vec<raw::Version> = self.by_ids("versions", ids.iter().collect())?;
        Ok(versions.into_iter().filter_map(|v| v.read(None)).collect())
    }

    /// Which versions files belong to. Files Modrinth doesn't have are left
    /// out. Each version's `file` is the one asked about, even if it isn't
    /// that version's main one.
    pub fn versions_by_hash(
        &self,
        hashes: &[FileHash],
    ) -> Result<BTreeMap<FileHash, Version>, Error> {
        let url = format!("{}/version_files", self.base);
        let mut found = BTreeMap::new();
        for some in hashes.chunks(HASHES_AT_ONCE) {
            let some: Vec<String> = some.iter().map(FileHash::to_hex).collect();
            let body = json!({ "hashes": some, "algorithm": "sha512" });
            let versions: HashMap<String, raw::Version> = self.net.post(&url, &body)?;
            found.extend(versions.into_iter().filter_map(|(hash, v)| {
                let hash = FileHash::from_hex(&hash).ok()?;
                Some((hash, v.read(Some(hash))?))
            }));
        }
        Ok(found)
    }

    pub fn search(&self, search: &Search) -> Result<SearchResults, Error> {
        let mut facets = Vec::new();
        if let Some(kind) = search.kind.name() {
            facets.push([format!("all_project_types:{kind}")]);
        }
        if let Some(loader) = search.loader {
            facets.push([format!("categories:{}", raw::loader_name(loader))]);
        }
        if let Some(game) = &search.game {
            facets.push([format!("versions:{}", raw::game_to_modrinth(game))]);
        }
        self.net.get(&format!(
            "{}/search?query={}&facets={}&offset={}&limit={}",
            self.base,
            encode(&search.query),
            encode(&json!(facets).to_string()),
            search.offset,
            search.limit.min(100),
        ))
    }

    fn get_or_none<T: DeserializeOwned>(&self, url: &str) -> Result<Option<T>, Error> {
        match self.net.get(url) {
            Ok(found) => Ok(Some(found)),
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn by_ids<I: serde::Serialize, T: DeserializeOwned>(
        &self,
        what: &str,
        ids: Vec<I>,
    ) -> Result<Vec<T>, Error> {
        let mut found = Vec::new();
        for some in ids.chunks(IDS_AT_ONCE) {
            let ids = json!(some).to_string();
            let extra = if what == "versions" { "&include_changelog=false" } else { "" };
            let url = format!("{}/{what}?ids={}{extra}", self.base, encode(&ids));
            found.extend(self.net.get::<Vec<T>>(&url)?);
        }
        Ok(found)
    }
}

/// Whether something can be an id or a slug at all. Nothing else is put in a
/// URL's path.
fn is_project_id(s: &str) -> bool {
    (3..=64).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_!@$()`.+,\"-'".contains(&b))
        && s.bytes().any(|b| b != b'.')
}
