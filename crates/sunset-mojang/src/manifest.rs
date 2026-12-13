// SPDX-License-Identifier: GPL-2.0-or-later
//! The list of versions. Its order is the order of versions.

use std::path::PathBuf;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sunset_net::{Checksum, Download};
use sunset_types::{FileName, GameVersion, GameVersionId, Sha1Hash, VersionKind};

use crate::Folder;
use crate::file::is_name;

/// The oldest version the launcher starts (PLAN.md).
const OLDEST: &str = "1.14";

/// Newest first. Written as it's read, so that it can be kept for when there is
/// no network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Raw")]
pub struct Manifest {
    pub versions: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: FileName,
    #[serde(rename = "type")]
    pub kind: VersionKind,
    /// Where its version JSON is.
    pub url: String,
    /// Of the version JSON. Mojang sometimes changes one after it was released.
    pub sha1: Sha1Hash,
    pub release_time: Timestamp,
}

#[derive(Deserialize)]
struct Raw {
    versions: Vec<Value>,
}

impl TryFrom<Raw> for Manifest {
    type Error = serde_json::Error;

    /// Versions of a kind that isn't known, or whose id can't be a file's name,
    /// are left out: nothing can be done with them.
    fn try_from(raw: Raw) -> Result<Self, serde_json::Error> {
        let usable = |v: &Value| {
            VersionKind::deserialize(&v["type"]).is_ok() && v["id"].as_str().is_some_and(is_name)
        };
        let versions = raw.versions.into_iter().filter(usable).map(serde_json::from_value);
        Ok(Self { versions: versions.collect::<Result<_, _>>()? })
    }
}

impl Manifest {
    pub fn get(&self, id: &GameVersionId) -> Option<&Entry> {
        self.versions.iter().find(|v| v.id.as_str() == id.as_str())
    }

    /// Those the launcher can start, for the resolver.
    pub fn game_versions(&self) -> Vec<GameVersion> {
        let oldest = self.versions.iter().position(|v| v.id.as_str() == OLDEST);
        let count = oldest.map_or(self.versions.len(), |i| i + 1);
        self.versions[..count].iter().map(Entry::game_version).collect()
    }

    /// Whether the launcher can start it. `false` too if there is no such version.
    pub fn is_supported(&self, id: &GameVersionId) -> bool {
        let position = |id: &str| self.versions.iter().position(|v| v.id.as_str() == id);
        position(id.as_str()).is_some_and(|i| position(OLDEST).is_none_or(|oldest| i <= oldest))
    }
}

impl Entry {
    pub fn game_id(&self) -> GameVersionId {
        self.id.as_str().into()
    }

    pub fn download(&self, folder: &Folder) -> Download {
        self.download_to(folder.version(&self.id))
    }

    fn download_to(&self, to: PathBuf) -> Download {
        Download {
            urls: vec![self.url.clone()],
            to,
            checksum: Some(Checksum::Sha1(self.sha1)),
            size: None,
        }
    }

    fn game_version(&self) -> GameVersion {
        GameVersion {
            id: self.game_id(),
            kind: self.kind,
            april_fools: self.is_april_fools(),
            data_version: None,
            fabric_id: None,
            released: Some(self.release_time),
        }
    }

    /// The manifest doesn't say. They are snapshots from around that day, whose
    /// names ordinary snapshots of their time don't have: `24w14potato`, and also
    /// `26w14a`, as weekly names ended with `25w46a`.
    fn is_april_fools(&self) -> bool {
        let date = self.release_time.to_string();
        let around = matches!(date.get(5..10), Some("03-31" | "04-01" | "04-02"));
        let weekly = is_weekly(self.id.as_str()) && date.as_str() < "2026";
        let versioned = is_versioned(self.id.as_str());
        self.kind == VersionKind::Snapshot && around && !weekly && !versioned
    }
}

/// `25w41a`
fn is_weekly(id: &str) -> bool {
    let b = id.as_bytes();
    let digits = |r: &[u8]| r.iter().all(u8::is_ascii_digit);
    b.len() == 6 && digits(&b[..2]) && b[2] == b'w' && digits(&b[3..5]) && b[5].is_ascii_lowercase()
}

/// `26.1-snapshot-3`, `1.21-rc1`, `1.14 Pre-Release 2`
fn is_versioned(id: &str) -> bool {
    let (release, rest) = id.split_once(['-', ' ']).unwrap_or((id, ""));
    let what = rest.trim_end_matches(|c: char| c.is_ascii_digit());
    let known = ["snapshot-", "pre", "pre-", "rc", "rc-", "Pre-Release ", "Release Candidate "];
    release.split('.').all(|n| n.parse::<u32>().is_ok()) && known.contains(&what)
}
