// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{GameRange, NumberRange, ParseError, serde_as_string};

/// How an instance chooses its Minecraft version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GamePolicy {
    LatestRelease,
    LatestSnapshot,
    Exact,
    FollowPack,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LoaderPolicy {
    #[default]
    Latest,
    Exact,
}

/// The platform's own stability field. A lower one is more stable.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum Channel {
    #[default]
    Release,
    Beta,
    Alpha,
}

/// Whether leaving a mod (or pack) out is safe for the worlds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Droppable {
    /// Guess from the mod's metadata.
    #[default]
    Auto,
    Yes,
    No,
}

/// `latest`, `exact` or a range such as `0.6.x`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VersionPolicy {
    #[default]
    Latest,
    /// The pinned version; without one, whichever is installed.
    Exact,
    Range(NumberRange),
}

impl FromStr for VersionPolicy {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        Ok(match s {
            "latest" => Self::Latest,
            "exact" => Self::Exact,
            range => Self::Range(range.parse()?),
        })
    }
}

impl fmt::Display for VersionPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Latest => f.write_str("latest"),
            Self::Exact => f.write_str("exact"),
            Self::Range(range) => range.fmt(f),
        }
    }
}

serde_as_string!(VersionPolicy);

/// Which Minecraft versions a pack update may move a `follow-pack` instance to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameAxis {
    Any,
    /// Only the one it's on.
    Same,
    Range(GameRange),
}

impl FromStr for GameAxis {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        Ok(match s {
            "latest" => Self::Any,
            "exact" => Self::Same,
            range => Self::Range(range.parse()?),
        })
    }
}

impl fmt::Display for GameAxis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("latest"),
            Self::Same => f.write_str("exact"),
            Self::Range(range) => range.fmt(f),
        }
    }
}

serde_as_string!(GameAxis);

/// A pack's update policy: one rule per axis. Written `"latest"`, `"exact"` or
/// `{ pack = "3.x", mc = "1.21.x", channel = "beta" }`. `mc` defaults to
/// `exact` when `pack` is given and to `latest` otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawPackPolicy", into = "RawPackPolicy")]
pub struct PackPolicy {
    pub pack: VersionPolicy,
    pub mc: GameAxis,
    pub channel: Channel,
}

impl PackPolicy {
    pub const LATEST: Self =
        Self { pack: VersionPolicy::Latest, mc: GameAxis::Any, channel: Channel::Release };
    pub const EXACT: Self =
        Self { pack: VersionPolicy::Exact, mc: GameAxis::Same, channel: Channel::Release };
}

impl Default for PackPolicy {
    fn default() -> Self {
        Self::LATEST
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum RawPackPolicy {
    Word(Word),
    Axes(RawAxes),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Word {
    Latest,
    Exact,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAxes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pack: Option<VersionPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mc: Option<GameAxis>,
    #[serde(default)]
    channel: Channel,
}

impl From<RawPackPolicy> for PackPolicy {
    fn from(raw: RawPackPolicy) -> Self {
        match raw {
            RawPackPolicy::Word(Word::Latest) => Self::LATEST,
            RawPackPolicy::Word(Word::Exact) => Self::EXACT,
            RawPackPolicy::Axes(RawAxes { pack, mc, channel }) => Self {
                mc: mc.unwrap_or(match pack {
                    Some(_) => GameAxis::Same,
                    None => GameAxis::Any,
                }),
                pack: pack.unwrap_or_default(),
                channel,
            },
        }
    }
}

impl From<PackPolicy> for RawPackPolicy {
    fn from(p: PackPolicy) -> Self {
        if p == PackPolicy::LATEST {
            Self::Word(Word::Latest)
        } else if p == PackPolicy::EXACT {
            Self::Word(Word::Exact)
        } else {
            Self::Axes(RawAxes { pack: Some(p.pack), mc: Some(p.mc), channel: p.channel })
        }
    }
}
