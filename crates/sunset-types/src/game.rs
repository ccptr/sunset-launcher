// SPDX-License-Identifier: GPL-2.0-or-later
//! Minecraft versions. Their order comes from the manifest, never from their
//! names; names are only parsed for ranges such as `1.21.x`.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{GameVersionId, ParseError, serde_as_string};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    Release,
    /// Snapshots, pre-releases and release candidates.
    Snapshot,
    OldBeta,
    OldAlpha,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameVersion {
    pub id: GameVersionId,
    pub kind: VersionKind,
    pub april_fools: bool,
    /// The world data version, once the client jar has been read.
    pub data_version: Option<i32>,
    /// What Fabric Loader calls this version when it checks a mod's
    /// `minecraft` dependency (`1.21.2-alpha.24.33.a` for `24w33a`). Absent
    /// when not known; a release's own id is used then.
    pub fabric_id: Option<String>,
    /// When Mojang released it, if known.
    pub released: Option<Timestamp>,
}

impl GameVersion {
    /// The version to check `minecraft` dependencies against, if known.
    pub fn loader_visible_id(&self) -> Option<&str> {
        match (&self.fabric_id, self.kind) {
            (Some(id), _) => Some(id),
            (None, VersionKind::Release) => Some(self.id.as_str()),
            (None, _) => None,
        }
    }
}

/// The release a version belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    /// `[1, 21, 4]` for `1.21.4`, `[26, 1]` for `26.1-snapshot-3`.
    pub release: Vec<u32>,
    pub pre_release: bool,
}

impl Family {
    /// The family of `versions[index]`, where `versions` is in manifest order
    /// (newest first). `None` for a snapshot of a release that isn't out yet
    /// and that doesn't name it.
    pub fn of(versions: &[GameVersion], index: usize) -> Option<Self> {
        let version = &versions[index];
        let id = version.id.as_str();
        if version.kind == VersionKind::Release {
            return Some(Self { release: dotted(id)?, pre_release: false });
        }
        // `26.1-snapshot-3`, `1.21-rc1`, `1.14 Pre-Release 2`
        let name = id.split(['-', ' ']).next().and_then(dotted);
        let release = match name {
            Some(release) if id.contains(['-', ' ']) => release,
            // `25w41a`: the first release after it.
            _ => versions[..index]
                .iter()
                .rev()
                .find(|v| v.kind == VersionKind::Release)
                .and_then(|v| dotted(v.id.as_str()))?,
        };
        Some(Self { release, pre_release: true })
    }
}

fn dotted(s: &str) -> Option<Vec<u32>> {
    s.split('.').map(|part| part.parse().ok()).collect()
}

/// `1.21.x`, `26.x` or one exact version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameRange {
    Family(Vec<u32>),
    Exact(GameVersionId),
}

impl GameRange {
    /// Whether `versions[index]` is in the range. Families only include
    /// pre-releases when asked to.
    pub fn contains(&self, versions: &[GameVersion], index: usize, pre_releases: bool) -> bool {
        match self {
            Self::Exact(id) => versions[index].id == *id,
            Self::Family(prefix) => Family::of(versions, index)
                .is_some_and(|f| f.release.starts_with(prefix) && (pre_releases || !f.pre_release)),
        }
    }
}

impl FromStr for GameRange {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let err = || ParseError::new("Minecraft version range", s);
        match s.strip_suffix(".x") {
            Some(prefix) => Ok(Self::Family(dotted(prefix).ok_or_else(err)?)),
            None if s.is_empty() || s.contains('*') => Err(err()),
            None => Ok(Self::Exact(s.into())),
        }
    }
}

impl fmt::Display for GameRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(id) => id.fmt(f),
            Self::Family(prefix) => {
                prefix.iter().try_for_each(|n| write!(f, "{n}."))?;
                f.write_str("x")
            }
        }
    }
}

serde_as_string!(GameRange);

#[cfg(test)]
mod tests {
    use super::*;

    fn versions() -> Vec<GameVersion> {
        use VersionKind::*;
        [
            ("26.2-snapshot-1", Snapshot),
            ("26.1.2", Release),
            ("26.1-snapshot-3", Snapshot),
            ("1.21.11", Release),
            ("1.21.11-rc3", Snapshot),
            ("25w41a", Snapshot),
            ("1.21.10", Release),
            ("1.14", Release),
            ("1.14 Pre-Release 1", Snapshot),
            ("b1.7.3", OldBeta),
        ]
        .map(|(id, kind)| GameVersion {
            id: id.into(),
            kind,
            april_fools: false,
            data_version: None,
            fabric_id: None,
            released: None,
        })
        .into()
    }

    fn family(id: &str) -> (Vec<u32>, bool) {
        let all = versions();
        let i = all.iter().position(|v| v.id.as_str() == id).unwrap();
        let f = Family::of(&all, i).unwrap();
        (f.release, f.pre_release)
    }

    #[test]
    fn families() {
        assert_eq!(family("26.1.2"), (vec![26, 1, 2], false));
        assert_eq!(family("26.2-snapshot-1"), (vec![26, 2], true));
        assert_eq!(family("1.21.11-rc3"), (vec![1, 21, 11], true));
        assert_eq!(family("25w41a"), (vec![1, 21, 11], true));
        assert_eq!(family("1.14 Pre-Release 1"), (vec![1, 14], true));
    }

    #[test]
    fn unreleased_old_style_snapshot_has_no_family() {
        let mut all = versions();
        all.insert(0, GameVersion { id: "27w01a".into(), ..all[0].clone() });
        assert_eq!(Family::of(&all, 0), None);
    }

    #[test]
    fn ranges() {
        let all = versions();
        let matching = |range: &str, pre| -> Vec<String> {
            let range: GameRange = range.parse().unwrap();
            (0..all.len())
                .filter(|&i| range.contains(&all, i, pre))
                .map(|i| all[i].id.to_string())
                .collect()
        };
        assert_eq!(matching("1.21.x", false), ["1.21.11", "1.21.10"]);
        assert_eq!(matching("1.21.x", true), ["1.21.11", "1.21.11-rc3", "25w41a", "1.21.10"]);
        assert_eq!(matching("26.x", false), ["26.1.2"]);
        assert_eq!(matching("25w41a", false), ["25w41a"]);
        // 1.2.x must not match 1.21.
        assert!(matching("1.2.x", true).is_empty());
        for s in ["1.21.x", "26.x", "26.1.2"] {
            assert_eq!(s.parse::<GameRange>().unwrap().to_string(), s);
        }
        assert!("y.x".parse::<GameRange>().is_err());
        assert!("".parse::<GameRange>().is_err());
    }
}
