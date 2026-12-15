// SPDX-License-Identifier: GPL-2.0-or-later
//! What the API sends, and how it's read. Anything not known yet is read as
//! the most cautious thing it could be.

use jiff::Timestamp;
use serde::Deserialize;
use sunset_types::{
    Channel, GameVersionId, Jar, Loader, ModKey, ModVersion, Sides, Support, VersionId,
};

use crate::{GAME, Project as Read, RemoteFile, SearchHit, Version};

/// What a project is, by the class CurseForge files it under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mod,
    Modpack,
    ResourcePack,
    ShaderPack,
    /// A world, a data pack, a plugin, or something newer.
    Other,
}

const CLASSES: [(Kind, u32); 4] =
    [(Kind::Mod, 6), (Kind::Modpack, 4471), (Kind::ResourcePack, 12), (Kind::ShaderPack, 6552)];

impl Kind {
    pub(crate) fn class(self) -> Option<u32> {
        CLASSES.iter().find(|(kind, _)| *kind == self).map(|(_, class)| *class)
    }

    fn of_class(class: Option<u32>) -> Self {
        let found = CLASSES.iter().find(|(_, c)| Some(*c) == class);
        found.map_or(Self::Other, |(kind, _)| *kind)
    }
}

#[derive(Deserialize)]
pub(crate) struct One<T> {
    pub data: T,
}

#[derive(Deserialize)]
pub(crate) struct Many<T> {
    pub data: Vec<T>,
}

#[derive(Deserialize)]
pub(crate) struct Page<T> {
    pub data: Vec<T>,
    pub pagination: Pagination,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pagination {
    pub total_count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Project {
    id: u64,
    game_id: u32,
    name: String,
    slug: String,
    #[serde(default)]
    summary: String,
    class_id: Option<u32>,
    #[serde(default)]
    links: Links,
    /// Absent or `null` is read as no.
    allow_mod_distribution: Option<bool>,
    #[serde(default)]
    download_count: u64,
    #[serde(default)]
    authors: Vec<Author>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Links {
    #[serde(default)]
    website_url: String,
}

#[derive(Deserialize)]
struct Author {
    name: String,
}

impl Project {
    /// `None` if it isn't Minecraft's.
    pub fn read(self) -> Option<Read> {
        (self.game_id == GAME).then(|| Read {
            key: ModKey::CurseForge(self.id.to_string()),
            slug: self.slug,
            title: self.name,
            description: self.summary,
            kind: Kind::of_class(self.class_id),
            page: self.links.website_url,
            distributable: self.allow_mod_distribution == Some(true),
        })
    }

    pub fn hit(mut self) -> Option<SearchHit> {
        let author = std::mem::take(&mut self.authors).into_iter().next();
        let downloads = self.download_count;
        Some(SearchHit {
            project: self.read()?,
            author: author.map(|a| a.name).unwrap_or_default(),
            downloads,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct File {
    id: u64,
    pub mod_id: u64,
    #[serde(default)]
    is_available: bool,
    display_name: String,
    file_name: String,
    release_type: u8,
    file_status: u8,
    #[serde(default)]
    hashes: Vec<Hash>,
    file_date: Timestamp,
    file_length: u64,
    download_url: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    dependencies: Vec<Dependency>,
    #[serde(default)]
    is_server_pack: bool,
    file_fingerprint: Option<u64>,
}

/// What `fingerprints` found.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fingerprints {
    pub exact_matches: Option<Vec<Match>>,
}

#[derive(Deserialize)]
pub(crate) struct Match {
    pub file: File,
}

#[derive(Deserialize)]
struct Hash {
    value: String,
    algo: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dependency {
    mod_id: u64,
    relation_type: u8,
}

/// The loaders CurseForge tags files with that the launcher doesn't know.
const OTHER_LOADERS: [&str; 5] = ["Forge", "Quilt", "LiteLoader", "Cauldron", "Rift"];

/// `fileStatus`: approved, and released.
const PUBLIC: [u8; 2] = [4, 10];
/// `relationType`: a required dependency. Embedded ones come with the jar, and
/// incompatible ones are for the jar to say.
const REQUIRED: u8 = 3;
const SHA1: u8 = 1;

impl File {
    pub fn date(&self) -> Timestamp {
        self.file_date
    }

    pub fn id(&self) -> VersionId {
        VersionId::from(self.id.to_string())
    }

    pub fn fingerprint(&self) -> Option<u32> {
        self.file_fingerprint.and_then(|f| u32::try_from(f).ok())
    }

    /// As a version of `project`. `None` if it can't be used: not public, a
    /// server pack, or without a SHA-1 or a name a file can have.
    pub fn read(self, project: &Read) -> Option<Version> {
        let usable = self.is_available
            && PUBLIC.contains(&self.file_status)
            && !self.is_server_pack
            && project.key == ModKey::CurseForge(self.mod_id.to_string());
        if !usable {
            return None;
        }
        let sha1 = self.hashes.iter().find(|h| h.algo == SHA1)?.value.parse().ok()?;
        let name = self.file_name.parse().ok()?;
        let mut requires = Vec::new();
        for dep in &self.dependencies {
            let key = ModKey::CurseForge(dep.mod_id.to_string());
            if dep.relation_type == REQUIRED && !requires.contains(&key) {
                requires.push(key);
            }
        }
        let tags = &self.game_versions;
        let tagged = |name: &str| tags.iter().any(|t| t.eq_ignore_ascii_case(name));
        let loaders = [(Loader::Fabric, "Fabric"), (Loader::NeoForge, "NeoForge")];
        let loaders: Vec<Loader> =
            loaders.iter().filter(|(_, n)| tagged(n)).map(|(l, _)| *l).collect();
        let foreign = loaders.is_empty() && OTHER_LOADERS.iter().any(|n| tagged(n));
        let file = RemoteFile {
            // The author's wish counts, whatever the API gives.
            url: self.download_url.filter(|_| project.distributable),
            page: format!("{}/download/{}", project.page.trim_end_matches('/'), self.id),
            name,
            size: self.file_length,
            sha1,
        };
        Some(Version {
            project: project.key.clone(),
            kind: project.kind,
            title: self.display_name,
            version: ModVersion {
                id: VersionId::from(self.id.to_string()),
                number: String::new(),
                channel: match self.release_type {
                    1 => Channel::Release,
                    2 => Channel::Beta,
                    _ => Channel::Alpha,
                },
                published: self.file_date,
                game_versions: tags.iter().filter_map(|t| game_version(t)).collect(),
                loaders,
                requires,
                sides: sides(tagged("Client"), tagged("Server")),
                file: None,
                file_name: Some(file.name.clone()),
                manual_download: file.url.is_none(),
                jar: Jar::Unread,
            },
            file,
            foreign,
        })
    }
}

/// From the `Client` and `Server` tags.
fn sides(client: bool, server: bool) -> Sides {
    use Support::*;
    let (client, server) = match (client, server) {
        (true, true) => (Required, Required),
        (true, false) => (Required, Unsupported),
        // Singleplayer runs a server too, which such a mod also runs on.
        (false, true) => (Optional, Required),
        (false, false) => (Unknown, Unknown),
    };
    Sides { client, server }
}

/// A game version a file is tagged with. Its other tags (loaders, sides, Java
/// versions) don't start with a digit. CurseForge has one tag for all of a
/// release's snapshots, such as `26.4-snapshot` or `1.20-Snapshot`, which isn't
/// any one game version.
fn game_version(tag: &str) -> Option<GameVersionId> {
    let snapshots = tag.to_ascii_lowercase().ends_with("-snapshot");
    (tag.starts_with(|c: char| c.is_ascii_digit()) && !snapshots).then(|| tag.into())
}

pub(crate) fn loader_type(loader: Loader) -> u8 {
    match loader {
        Loader::Fabric => 4,
        Loader::NeoForge => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_versions() {
        for (tag, read) in [
            ("26.4", Some("26.4")),
            ("1.21.11", Some("1.21.11")),
            ("26.4-snapshot", None),
            ("1.20-Snapshot", None),
            ("Fabric", None),
            ("Client", None),
            ("Java 21", None),
            ("Iris", None),
        ] {
            assert_eq!(game_version(tag), read.map(GameVersionId::from), "{tag}");
        }
    }

    #[test]
    fn sides_from_tags() {
        use Support::*;
        let both = |client, server| Sides { client, server };
        assert_eq!(sides(true, true), both(Required, Required));
        assert_eq!(sides(true, false), both(Required, Unsupported));
        assert_eq!(sides(false, true), both(Optional, Required));
        assert_eq!(sides(false, false), Sides::default());
    }

    #[test]
    fn kinds() {
        for kind in [Kind::Mod, Kind::Modpack, Kind::ResourcePack, Kind::ShaderPack] {
            assert_eq!(Kind::of_class(kind.class()), kind);
        }
        assert_eq!(Kind::Other.class(), None);
        assert_eq!(Kind::of_class(Some(6945)), Kind::Other);
    }
}
