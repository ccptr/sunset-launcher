// SPDX-License-Identifier: GPL-2.0-or-later
//! What the API sends, and how it's read. Anything not known yet is read as
//! the most cautious thing it could be.

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use sunset_types::{
    Channel, FileHash, GameVersionId, Jar, Loader, ModKey, ModVersion, Sides, Support, VersionId,
};

use crate::RemoteFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Mod,
    Modpack,
    #[serde(rename = "resourcepack")]
    ResourcePack,
    #[serde(rename = "shader")]
    ShaderPack,
    /// A data pack, a server plugin, or something newer.
    #[serde(other)]
    Other,
}

impl Kind {
    pub(crate) fn name(self) -> Option<&'static str> {
        match self {
            Self::Mod => Some("mod"),
            Self::Modpack => Some("modpack"),
            Self::ResourcePack => Some("resourcepack"),
            Self::ShaderPack => Some("shader"),
            Self::Other => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Project {
    #[serde(rename = "id", deserialize_with = "key")]
    pub key: ModKey,
    /// The readable name in its URL. Can change at any time.
    pub slug: String,
    pub title: String,
    pub description: String,
    /// Modrinth calls anything that has a mod among its versions a mod.
    #[serde(rename = "project_type")]
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SearchHit {
    #[serde(rename = "project_id", deserialize_with = "key")]
    pub key: ModKey,
    #[serde(default)]
    pub slug: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub author: String,
    pub downloads: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SearchResults {
    pub hits: Vec<SearchHit>,
    /// How many there are altogether.
    #[serde(rename = "total_hits")]
    pub total: u64,
}

fn key<'de, D: Deserializer<'de>>(d: D) -> Result<ModKey, D::Error> {
    String::deserialize(d).map(ModKey::Modrinth)
}

#[derive(Deserialize)]
pub(crate) struct Version {
    id: String,
    project_id: String,
    name: String,
    version_number: String,
    version_type: VersionType,
    date_published: Timestamp,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    #[serde(default)]
    environment: Environment,
    #[serde(default)]
    dependencies: Vec<Dependency>,
    files: Vec<File>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum VersionType {
    Release,
    Beta,
    #[serde(other)]
    Alpha,
}

/// Where a version runs. It replaces the project's `client_side` and
/// `server_side`, which are deprecated and the same for all its versions.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Environment {
    ClientAndServer,
    ClientOnly,
    ClientOnlyServerOptional,
    SingleplayerOnly,
    ServerOnly,
    ServerOnlyClientOptional,
    DedicatedServerOnly,
    ClientOrServer,
    ClientOrServerPrefersBoth,
    #[default]
    #[serde(other)]
    Unknown,
}

impl Environment {
    fn sides(self) -> Sides {
        use Support::*;
        let (client, server) = match self {
            // Singleplayer runs a server too, and that is what such a mod is
            // for, so leaving it out isn't safe for the worlds.
            Self::ClientAndServer | Self::SingleplayerOnly => (Required, Required),
            Self::ClientOnly => (Required, Unsupported),
            Self::ClientOnlyServerOptional => (Required, Optional),
            // Both run in singleplayer, on its server.
            Self::ServerOnly | Self::ServerOnlyClientOptional => (Optional, Required),
            Self::DedicatedServerOnly => (Unsupported, Required),
            Self::ClientOrServer | Self::ClientOrServerPrefersBoth => (Optional, Optional),
            Self::Unknown => (Unknown, Unknown),
        };
        Sides { client, server }
    }
}

#[derive(Deserialize)]
struct Dependency {
    project_id: Option<String>,
    dependency_type: String,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    hashes: Hashes,
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    size: u64,
}

#[derive(Default, Deserialize)]
struct Hashes {
    sha512: Option<String>,
}

impl File {
    fn read(&self) -> Option<RemoteFile> {
        let hash = FileHash::from_hex(self.hashes.sha512.as_deref()?).ok()?;
        is_file_name(&self.filename).then(|| RemoteFile {
            url: self.url.clone(),
            name: self.filename.clone(),
            size: self.size,
            hash,
        })
    }
}

/// Whether a name stays in the folder it's put in, on every platform.
fn is_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.chars().any(|c| c.is_control() || "/\\:".contains(c))
}

impl Version {
    /// With the file that has this hash, or else its main one. `None` if it
    /// has no file that can be used.
    pub(crate) fn read(self, hash: Option<FileHash>) -> Option<crate::Version> {
        let file = match hash {
            Some(hash) => self.files.iter().filter_map(File::read).find(|f| f.hash == hash)?,
            // The first is the main one when none is marked.
            None => self.files.iter().find(|f| f.primary).or(self.files.first())?.read()?,
        };
        let mut requires = Vec::new();
        for dep in self.dependencies {
            // Bundled ones come with the jar, and `incompatible` is for the
            // jar to say.
            if let ("required", Some(id)) = (dep.dependency_type.as_str(), dep.project_id) {
                let key = ModKey::Modrinth(id);
                if !requires.contains(&key) {
                    requires.push(key);
                }
            }
        }
        let loaders: Vec<Loader> = [Loader::Fabric, Loader::NeoForge]
            .into_iter()
            .filter(|&l| self.loaders.iter().any(|name| name == loader_name(l)))
            .collect();
        let foreign = loaders.is_empty() && !self.loaders.iter().all(|name| is_loaderless(name));
        Some(crate::Version {
            project: ModKey::Modrinth(self.project_id),
            title: self.name,
            version: ModVersion {
                id: VersionId::from(self.id),
                number: self.version_number,
                channel: match self.version_type {
                    VersionType::Release => Channel::Release,
                    VersionType::Beta => Channel::Beta,
                    VersionType::Alpha => Channel::Alpha,
                },
                published: self.date_published,
                game_versions: self.game_versions.iter().map(|g| game_from_modrinth(g)).collect(),
                loaders,
                requires,
                sides: self.environment.sides(),
                file: Some(file.hash),
                manual_download: false,
                jar: Jar::Unread,
            },
            file,
            foreign,
        })
    }
}

pub(crate) fn loader_name(loader: Loader) -> &'static str {
    match loader {
        Loader::Fabric => "fabric",
        Loader::NeoForge => "neoforge",
    }
}

/// What Modrinth lists as a loader but the game doesn't need installed.
/// `minecraft` is a resource pack or a vanilla pack.
fn is_loaderless(name: &str) -> bool {
    matches!(name, "minecraft" | "mrpack" | "datapack" | "iris" | "optifine" | "canvas" | "vanilla")
}

/// The pre-releases Mojang's manifest calls `1.14 Pre-Release 1` and Modrinth
/// `1.14-pre1`. They both write later ones the second way.
const SPELLED_OUT: [&str; 3] = ["1.14", "1.14.1", "1.14.2"];
const SHAREWARE: (&str, &str) = ("3D Shareware v1.34", "3D-Shareware-v1.34");

pub(crate) fn game_to_modrinth(id: &GameVersionId) -> String {
    let id = id.as_str();
    match id.split_once(" Pre-Release ") {
        Some((release, n)) if SPELLED_OUT.contains(&release) => format!("{release}-pre{n}"),
        _ if id == SHAREWARE.0 => SHAREWARE.1.to_owned(),
        _ => id.to_owned(),
    }
}

fn game_from_modrinth(id: &str) -> GameVersionId {
    match id.split_once("-pre") {
        Some((release, n)) if SPELLED_OUT.contains(&release) => {
            format!("{release} Pre-Release {n}").into()
        }
        _ if id == SHAREWARE.1 => SHAREWARE.0.into(),
        _ => id.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_versions_have_mojangs_names() {
        for (mojang, modrinth) in [
            ("1.14 Pre-Release 1", "1.14-pre1"),
            ("1.14.2 Pre-Release 4", "1.14.2-pre4"),
            ("1.14.3-pre1", "1.14.3-pre1"),
            ("1.21-pre1", "1.21-pre1"),
            ("26.4-pre-2", "26.4-pre-2"),
            ("26.1.2", "26.1.2"),
            // Nothing is known to be called this, so it's left as it is.
            ("1.21 Pre-Release 1", "1.21 Pre-Release 1"),
            ("3D Shareware v1.34", "3D-Shareware-v1.34"),
        ] {
            assert_eq!(game_to_modrinth(&mojang.into()), modrinth);
            assert_eq!(game_from_modrinth(modrinth).as_str(), mojang);
        }
    }

    #[test]
    fn file_names_stay_in_their_folder() {
        for name in ["sodium-fabric-0.8.14+mc1.21.1.jar", "a b.zip", "..a.jar", "ü.jar"] {
            assert!(is_file_name(name), "{name}");
        }
        for name in ["", ".", "..", "../a.jar", "/a", "a\\b.jar", "C:a.jar", "a\0", "a\nb"] {
            assert!(!is_file_name(name), "{name:?}");
        }
    }
}
