// SPDX-License-Identifier: GPL-2.0-or-later
//! CurseForge's API for Minecraft: looking up projects and their files, and
//! searching. Reading only. Every request needs an API key.

mod fingerprint;
mod raw;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use jiff::Timestamp;
use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use sunset_net::{Checksum, Client, Download, Error, encode};
use sunset_types::{
    FileName, GameVersionId, Loader, ModKey, ModVersion, PackVersion, Sha1Hash, VersionId,
};

pub use fingerprint::fingerprint;
pub use raw::Kind;

const API: &str = "https://api.curseforge.com/v1";
/// Minecraft, to CurseForge.
const GAME: u32 = 432;
/// The most a page has.
const PAGE: u64 = 50;
/// How far into a list CurseForge goes: `index + pageSize` can't be more.
const DEEPEST: u64 = 10_000;
/// Ids in one request, which go in its body.
const IDS_AT_ONCE: usize = 1000;

/// An API key. It's never shown, and only goes in requests' headers.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// `None` if there's nothing in it.
    pub fn new(key: &str) -> Option<Self> {
        let key = key.trim();
        (!key.is_empty()).then(|| Self(key.to_owned()))
    }

    /// The one this build was made with, from `SUNSET_CURSEFORGE_API_KEY` when
    /// it was compiled.
    pub fn built_in() -> Option<Self> {
        option_env!("SUNSET_CURSEFORGE_API_KEY").and_then(Self::new)
    }
}

/// From `settings.toml`: a key with nothing in it isn't one.
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let key = String::deserialize(d)?;
        Self::new(&key).ok_or_else(|| D::Error::custom("an API key can't be empty"))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(…)")
    }
}

/// CurseForge's API. Projects and files are known by number; slugs can change.
#[derive(Debug, Clone)]
pub struct CurseForge {
    net: Client,
    base: String,
    key: Key,
}

/// Which of a project's files to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Left empty for resource and shader packs, which have no loader.
    pub loader: Option<Loader>,
    /// Files from before this aren't needed. Files come newest first, so the
    /// list stops at the page that reaches it; that page's older ones come too.
    pub since: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    pub query: String,
    /// `Other` searches everything.
    pub kind: Kind,
    pub loader: Option<Loader>,
    pub game: Option<GameVersionId>,
    /// `offset + limit` can't be more than 10,000.
    pub offset: u32,
    /// CurseForge gives 50 at most.
    pub limit: u32,
}

/// A mod, pack, resource pack or shader pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub key: ModKey,
    /// The readable name in its page's URL. Can change.
    pub slug: String,
    pub title: String,
    pub description: String,
    pub kind: Kind,
    /// Its page on CurseForge.
    pub page: String,
    /// Its author lets other programs download its files. When they don't,
    /// the user has to, from CurseForge's site.
    pub distributable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub project: Project,
    /// The first author it lists.
    pub author: String,
    pub downloads: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// How many there are altogether.
    pub total: u64,
}

/// A file of a mod, pack, resource pack or shader pack, as a version of it.
/// CurseForge has no version numbers, so `version.number` is empty until the
/// jar says, and it gives no SHA-512, so `version.file` is `None` until the
/// file is downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub project: ModKey,
    /// What the project is.
    pub kind: Kind,
    /// What its author called it.
    pub title: String,
    pub version: ModVersion,
    pub file: RemoteFile,
    /// It's only for loaders the launcher doesn't know.
    foreign: bool,
}

impl Version {
    /// As a version of a pack, if it is a modpack's zip for a loader the
    /// launcher knows, or none (a vanilla pack). It has no version number
    /// until it's read: it goes by what its author called it.
    pub fn pack(&self) -> Option<PackVersion> {
        let v = &self.version;
        let usable = self.kind == Kind::Modpack
            && !self.foreign
            && self.file.name.as_str().to_ascii_lowercase().ends_with(".zip");
        usable.then(|| PackVersion {
            id: v.id.clone(),
            number: self.title.clone(),
            channel: v.channel,
            published: v.published,
            game_versions: v.game_versions.clone(),
            loaders: v.loaders.clone(),
            manual_download: v.manual_download,
            contents: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    /// `None` if its author doesn't let other programs download it.
    pub url: Option<String>,
    /// Where on CurseForge's site a person can download it.
    pub page: String,
    pub name: FileName,
    pub size: u64,
    pub sha1: Sha1Hash,
}

impl RemoteFile {
    /// `None` if the user has to download it.
    pub fn download(&self, to: std::path::PathBuf) -> Option<Download> {
        Some(Download {
            urls: vec![self.url.clone()?],
            to,
            checksum: Some(Checksum::Sha1(self.sha1)),
            size: Some(self.size),
        })
    }
}

impl CurseForge {
    pub fn new(net: Client, key: Key) -> Self {
        Self::with_base(net, API, key)
    }

    /// With the API somewhere else.
    pub fn with_base(net: Client, base: &str, key: Key) -> Self {
        Self { net, base: base.to_owned(), key }
    }

    /// `None` if there is no such project, or it isn't Minecraft's.
    pub fn project(&self, id: &str) -> Result<Option<Project>, Error> {
        let Some(id) = number(id) else { return Ok(None) };
        let found: Option<raw::One<raw::Project>> =
            self.get_or_none(&format!("{}/mods/{id}", self.base))?;
        Ok(found.and_then(|one| one.data.read()))
    }

    /// By the slug in its page's URL, which is only unique for one kind. With
    /// [`Kind::Other`], of any kind: a mod's first, then a resource pack's, a
    /// shader pack's, a modpack's, and anything else's. `None` if there is no
    /// such project.
    pub fn project_by_slug(&self, slug: &str, kind: Kind) -> Result<Option<Project>, Error> {
        let mut url = format!("{}/mods/search?gameId={GAME}&slug={}", self.base, encode(slug));
        if let Some(class) = kind.class() {
            url += &format!("&classId={class}");
        }
        let found: raw::Page<raw::Project> = self.get(&url)?;
        let found = found.data.into_iter().filter_map(raw::Project::read);
        let rank = |p: &Project| {
            [Kind::Mod, Kind::ResourcePack, Kind::ShaderPack, Kind::Modpack]
                .iter()
                .position(|k| *k == p.kind)
                .unwrap_or(4)
        };
        Ok(found.filter(|p| p.slug == slug).min_by_key(rank))
    }

    /// Those that exist, in any order.
    pub fn projects(&self, ids: &[&str]) -> Result<Vec<Project>, Error> {
        let ids: BTreeSet<u64> = ids.iter().filter_map(|id| number(id)).collect();
        Ok(self.projects_by_number(ids)?.into_iter().filter_map(raw::Project::read).collect())
    }

    /// A project's files, newest first. `None` if there is no such project.
    pub fn versions(&self, id: &str, filter: &Filter) -> Result<Option<Vec<Version>>, Error> {
        let Some(project) = self.project(id)? else { return Ok(None) };
        let id = number(id).unwrap_or_default();
        let mut url = format!("{}/mods/{id}/files?pageSize={PAGE}", self.base);
        if let Some(loader) = filter.loader {
            url += &format!("&modLoaderType={}", raw::loader_type(loader));
        }
        let mut versions = Vec::new();
        let mut index = 0;
        while index + PAGE <= DEEPEST {
            let page: raw::Page<raw::File> = self.get(&format!("{url}&index={index}"))?;
            let got = page.data.len() as u64;
            let reached = page.data.last().is_some_and(|f| filter.since > Some(f.date()));
            versions.extend(page.data.into_iter().filter_map(|f| f.read(&project)));
            index += got;
            if got == 0 || index >= page.pagination.total_count || reached {
                break;
            }
        }
        Ok(Some(versions))
    }

    /// Those that exist, of any projects, in any order.
    pub fn versions_by_id(&self, ids: &[VersionId]) -> Result<Vec<Version>, Error> {
        let ids: BTreeSet<u64> = ids.iter().filter_map(|id| number(id.as_str())).collect();
        let mut files: Vec<raw::File> = Vec::new();
        for some in ids.into_iter().collect::<Vec<_>>().chunks(IDS_AT_ONCE) {
            let url = format!("{}/mods/files", self.base);
            let found: raw::Many<raw::File> = self.post(&url, &json!({ "fileIds": some }))?;
            files.extend(found.data);
        }
        let projects = self.projects_of(&files)?;
        Ok(files.into_iter().filter_map(|f| read(&projects, f)).collect())
    }

    /// The files that have these [fingerprints](fingerprint), of any
    /// projects, by fingerprint. Those CurseForge doesn't know, or the
    /// launcher can't use, are left out.
    pub fn versions_by_fingerprint(
        &self,
        fingerprints: &[u32],
    ) -> Result<BTreeMap<u32, Version>, Error> {
        let wanted: BTreeSet<u32> = fingerprints.iter().copied().collect();
        let mut ids: Vec<(u32, VersionId)> = Vec::new();
        for some in wanted.iter().collect::<Vec<_>>().chunks(IDS_AT_ONCE) {
            let url = format!("{}/fingerprints/{GAME}", self.base);
            let found: raw::One<raw::Fingerprints> =
                self.post(&url, &json!({ "fingerprints": some }))?;
            for file in found.data.exact_matches.unwrap_or_default().into_iter().map(|m| m.file) {
                if let Some(fingerprint) = file.fingerprint().filter(|f| wanted.contains(f))
                    // The same file in two projects: the first CurseForge gives.
                    && !ids.iter().any(|(f, _)| *f == fingerprint)
                {
                    ids.push((fingerprint, file.id()));
                }
            }
        }
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        // What it says of the files themselves can be out of date: a file
        // still under review, long after it was released.
        let ask: Vec<VersionId> = ids.iter().map(|(_, id)| id.clone()).collect();
        let mut versions = self.versions_by_id(&ask)?;
        let mut found = BTreeMap::new();
        for (fingerprint, id) in ids {
            if let Some(at) = versions.iter().position(|v| v.version.id == id) {
                found.insert(fingerprint, versions.swap_remove(at));
            }
        }
        Ok(found)
    }

    pub fn search(&self, search: &Search) -> Result<SearchResults, Error> {
        let mut url = format!(
            "{}/mods/search?gameId={GAME}&searchFilter={}&sortField=2&sortOrder=desc",
            self.base,
            encode(&search.query),
        );
        if let Some(class) = search.kind.class() {
            url += &format!("&classId={class}");
        }
        if let Some(loader) = search.loader {
            url += &format!("&modLoaderType={}", raw::loader_type(loader));
        }
        if let Some(game) = &search.game {
            url += &format!("&gameVersion={}", encode(game.as_str()));
        }
        let limit = u64::from(search.limit).min(PAGE);
        let offset = u64::from(search.offset).min(DEEPEST - limit);
        url += &format!("&index={offset}&pageSize={limit}");
        let page: raw::Page<raw::Project> = self.get(&url)?;
        let hits = page.data.into_iter().filter_map(raw::Project::hit).collect();
        Ok(SearchResults { hits, total: page.pagination.total_count })
    }

    /// The projects of `files`, that are Minecraft's.
    fn projects_of(&self, files: &[raw::File]) -> Result<Vec<Project>, Error> {
        let found = self.projects_by_number(files.iter().map(|f| f.mod_id).collect())?;
        Ok(found.into_iter().filter_map(raw::Project::read).collect())
    }

    fn projects_by_number(&self, ids: BTreeSet<u64>) -> Result<Vec<raw::Project>, Error> {
        let mut found = Vec::new();
        for some in ids.into_iter().collect::<Vec<_>>().chunks(IDS_AT_ONCE) {
            let url = format!("{}/mods", self.base);
            let many: raw::Many<raw::Project> = self.post(&url, &json!({ "modIds": some }))?;
            found.extend(many.data);
        }
        Ok(found)
    }

    fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T, Error> {
        self.net.get_with(url, &[("x-api-key", &self.key.0)])
    }

    fn post<B: Serialize, T: DeserializeOwned>(&self, url: &str, body: &B) -> Result<T, Error> {
        self.net.post_with(url, body, &[("x-api-key", &self.key.0)])
    }

    fn get_or_none<T: DeserializeOwned>(&self, url: &str) -> Result<Option<T>, Error> {
        match self.get(url) {
            Ok(found) => Ok(Some(found)),
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// As a version of its project, one of `projects`.
fn read(projects: &[Project], file: raw::File) -> Option<Version> {
    let key = ModKey::CurseForge(file.mod_id.to_string());
    let project = projects.iter().find(|p| p.key == key)?;
    file.read(project)
}

/// A project's or file's number. Nothing else is put in a URL.
fn number(id: &str) -> Option<u64> {
    let digits = !id.is_empty() && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| id.parse().ok()).flatten()
}
