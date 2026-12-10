// SPDX-License-Identifier: GPL-2.0-or-later
//! What the platforms and the jars say exists. API clients fill these in; the
//! resolver reads them.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{Channel, FileHash, FileName, GameVersionId, ModKey, PackPath, Predicate, VersionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Loader {
    Fabric,
    NeoForge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoaderVersion {
    pub version: String,
    pub stable: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Support {
    Required,
    Optional,
    Unsupported,
    #[default]
    Unknown,
}

/// What an instance runs: the game a player plays, or a dedicated server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    #[default]
    Client,
    Server,
}

/// Where a mod runs, according to its platform. CurseForge's `Client` tag
/// without `Server` is client required, server unsupported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sides {
    pub client: Support,
    pub server: Support,
}

impl Sides {
    pub fn on(self, side: Side) -> Support {
        match side {
            Side::Client => self.client,
            Side::Server => self.server,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    #[default]
    Any,
    Client,
    Server,
}

impl Environment {
    /// Whether the loader loads it on that side.
    pub fn runs_on(self, side: Side) -> bool {
        match self {
            Self::Any => true,
            Self::Client => side == Side::Client,
            Self::Server => side == Side::Server,
        }
    }
}

/// A mod id a jar provides, with its version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provided {
    pub id: String,
    pub version: String,
    /// Where it is loaded: a bundled jar can be for one side only.
    #[serde(default, skip_serializing_if = "is_any")]
    pub environment: Environment,
}

fn is_any(e: &Environment) -> bool {
    *e == Environment::Any
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JarDep {
    pub id: String,
    pub versions: Predicate,
}

/// What a jar's own metadata says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JarMeta {
    pub id: String,
    pub version: String,
    pub environment: Environment,
    /// Aliases (`provides`) and bundled jars.
    pub provides: Vec<Provided>,
    /// Required dependencies only, including `minecraft` and `fabricloader`.
    pub depends: Vec<JarDep>,
    /// What the loader refuses to start this mod with.
    pub breaks: Vec<JarDep>,
}

impl JarMeta {
    /// Every mod id the jar has on a side, with its version. Its own comes
    /// first.
    pub fn provided(&self, side: Side) -> impl Iterator<Item = (&str, &str)> {
        let provides = self.provides.iter().filter(move |p| p.environment.runs_on(side));
        std::iter::once((self.id.as_str(), self.version.as_str()))
            .chain(provides.map(|p| (p.id.as_str(), p.version.as_str())))
    }

    pub fn satisfies(&self, dep: &JarDep, side: Side) -> bool {
        self.provided(side).any(|(id, version)| id == dep.id && dep.versions.matches(version))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Jar {
    /// Not downloaded yet.
    #[default]
    Unread,
    Read(JarMeta),
    /// Read, and it has no metadata for a loader we know.
    NoMetadata,
}

impl Jar {
    pub fn meta(&self) -> Option<&JarMeta> {
        match self {
            Self::Read(meta) => Some(meta),
            Self::Unread | Self::NoMetadata => None,
        }
    }
}

/// One version of a mod, resource pack or shader pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModVersion {
    pub id: VersionId,
    /// The platform's version string, whatever it looks like.
    pub number: String,
    pub channel: Channel,
    pub published: Timestamp,
    pub game_versions: Vec<GameVersionId>,
    /// Empty for resource and shader packs.
    pub loaders: Vec<Loader>,
    /// Required dependencies, as the platform lists them. Once the jar has
    /// been read, they only say where to get what the jar depends on.
    pub requires: Vec<ModKey>,
    pub sides: Sides,
    /// Absent when the platform doesn't give a SHA-512 (CurseForge) and the
    /// file isn't downloaded yet.
    pub file: Option<FileHash>,
    /// What the file is called in an instance.
    pub file_name: Option<FileName>,
    /// The author blocks third-party downloads, so the user has to fetch it.
    pub manual_download: bool,
    pub jar: Jar,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackMod {
    pub key: ModKey,
    pub version: ModVersion,
}

/// A file a pack installs outside `mods/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackFile {
    pub path: PackPath,
    pub hash: FileHash,
}

/// The loader a pack was made with, and the version it names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackLoader {
    pub kind: Loader,
    pub version: String,
}

/// What a pack version's file says, once it has been read. It goes over the
/// platform's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackContents {
    /// The one game version it was made for.
    pub game: GameVersionId,
    /// None for a vanilla pack.
    pub loader: Option<PackLoader>,
    /// Jars no platform knows are keyed by their hash.
    pub mods: Vec<PackMod>,
    pub files: Vec<PackFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackVersion {
    pub id: VersionId,
    pub number: String,
    pub channel: Channel,
    pub published: Timestamp,
    pub game_versions: Vec<GameVersionId>,
    pub loaders: Vec<Loader>,
    pub manual_download: bool,
    /// Absent until the pack file has been downloaded and read.
    pub contents: Option<PackContents>,
}
