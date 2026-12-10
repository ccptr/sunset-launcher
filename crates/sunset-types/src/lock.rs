// SPDX-License-Identifier: GPL-2.0-or-later
//! `instance.lock`: what is installed and why. Only the launcher writes it.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{FORMAT, FileHash, FileName, GameVersionId, Loader, ModKey, PackFile, VersionId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Lock {
    pub format: u32,
    /// Set when the lock is written; the resolver has no clock.
    #[serde(default, with = "toml_time", skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<Timestamp>,
    pub game: LockedGame,
    /// Absent when the instance runs vanilla.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<LockedLoader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<LockedPack>,
    #[serde(default, rename = "mod", skip_serializing_if = "Vec::is_empty")]
    pub mods: Vec<LockedMod>,
    #[serde(default, rename = "resource-pack", skip_serializing_if = "Vec::is_empty")]
    pub resource_packs: Vec<LockedContent>,
    #[serde(default, rename = "shader-pack", skip_serializing_if = "Vec::is_empty")]
    pub shader_packs: Vec<LockedContent>,
}

impl Lock {
    pub fn new(game: LockedGame) -> Self {
        Self {
            format: FORMAT,
            resolved_at: None,
            game,
            loader: None,
            pack: None,
            mods: Vec::new(),
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
        }
    }

    /// Whether both describe the same instance, whenever they were resolved.
    pub fn same_as(&self, other: &Self) -> bool {
        Self { resolved_at: other.resolved_at, ..self.clone() } == *other
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LockedGame {
    pub version: GameVersionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_version: Option<i32>,
    /// Set by a rollback, cleared by `sunset resume`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedLoader {
    /// What launching runs, which the spec may no longer say.
    pub kind: Loader,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackStatus {
    Active,
    Suspended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LockedPack {
    pub key: ModKey,
    pub version_id: VersionId,
    pub version_number: String,
    pub status: PackStatus,
    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PackFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Group {
    User,
    Pack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Active,
    Suspended,
    Shadowed,
    Disabled,
    /// It doesn't run on the instance's side, client or server, so it isn't
    /// installed.
    OtherSide,
}

/// Why something is suspended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    NoVersionFor(GameVersionId),
    /// The loader has no version for this game version.
    NoLoaderFor(GameVersionId),
    /// The instance has no loader: it runs vanilla, as the user chose. This
    /// doesn't hold an update back.
    NoLoader,
    /// A dependency the platform lists is missing, suspended or disabled.
    Needs(ModKey),
    /// A mod id the jar depends on is missing, or its version doesn't fit.
    NeedsMod(String),
    /// One of the two refuses to run with the other.
    IncompatibleWith(ModKey),
    /// The whole pack is suspended.
    PackSuspended,
}

/// What a shadowed mod is shadowed by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", untagged)]
pub enum ShadowedBy {
    Pack(PackWord),
    /// Another mod the user added that has the same mod id.
    Mod(ModKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackWord {
    Pack,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LockedMod {
    pub key: ModKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_id: Option<String>,
    pub group: Group,
    /// Absent if no version was ever installed. A suspended mod keeps its last
    /// good one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<VersionId>,
    /// The platform's name for that version, to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileHash>,
    /// What it is called in the instance. Recorded so that launching needs no
    /// platform.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<FileName>,
    pub droppable: bool,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<ShadowedBy>,
}

/// A resource or shader pack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LockedContent {
    pub key: ModKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<VersionId>,
    /// The platform's name for that version, to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileHash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<FileName>,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}

/// Timestamps as native TOML datetimes.
mod toml_time {
    use jiff::Timestamp;
    use serde::de::Error as _;
    use serde::ser::Error as _;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use toml::value::Datetime;

    pub fn serialize<S: Serializer>(t: &Option<Timestamp>, s: S) -> Result<S::Ok, S::Error> {
        let t = t.map(|t| t.to_string().parse::<Datetime>()).transpose();
        t.map_err(S::Error::custom)?.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Timestamp>, D::Error> {
        let t = Datetime::deserialize(d)?;
        t.to_string().parse().map(Some).map_err(D::Error::custom)
    }
}
