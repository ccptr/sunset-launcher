// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{FileHash, ParseError, serde_as_string};

macro_rules! string_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<T: Into<String>> From<T> for $name {
            fn from(s: T) -> Self {
                Self(s.into())
            }
        }
    };
}

string_id! {
    /// A Minecraft version as Mojang's manifest names it. Deliberately not
    /// `Ord` in any meaningful way: the manifest's order is the order.
    GameVersionId
}
string_id! {
    /// A platform's id for one version of a mod, pack or other content.
    VersionId
}

/// The name of a file. It stays in the folder it's put in, on every platform.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileName(String);

impl FileName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FileName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for FileName {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let stays = !matches!(s, "" | "." | "..")
            && !s.chars().any(|c| c.is_control() || "/\\:".contains(c));
        match stays {
            true => Ok(Self(s.to_owned())),
            false => Err(ParseError::new("file name", s)),
        }
    }
}

serde_as_string!(FileName);

/// Where content comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Modrinth,
    CurseForge,
    Local,
}

/// Identifies a mod, pack, resource pack or shader pack across versions.
/// Written `modrinth:AANobbMI`, `curseforge:394468` or `local:sha512:…`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModKey {
    Modrinth(String),
    CurseForge(String),
    /// A file no platform knows; it only ever has the one version.
    Local(Box<FileHash>),
}

impl ModKey {
    pub fn source(&self) -> Source {
        match self {
            Self::Modrinth(_) => Source::Modrinth,
            Self::CurseForge(_) => Source::CurseForge,
            Self::Local(_) => Source::Local,
        }
    }
}

impl fmt::Display for ModKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Modrinth(id) => write!(f, "modrinth:{id}"),
            Self::CurseForge(id) => write!(f, "curseforge:{id}"),
            Self::Local(hash) => write!(f, "local:{hash}"),
        }
    }
}

impl FromStr for ModKey {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        match s.split_once(':') {
            Some((_, "")) | None => Err(ParseError::new("content key", s)),
            // `mr:` and `cf:` are for typing; keys are written in full.
            Some(("modrinth" | "mr", id)) => Ok(Self::Modrinth(id.to_owned())),
            Some(("curseforge" | "cf", id)) => Ok(Self::CurseForge(id.to_owned())),
            Some(("local", hash)) => Ok(Self::Local(Box::new(hash.parse()?))),
            Some(_) => Err(ParseError::new("content key", s)),
        }
    }
}

serde_as_string!(ModKey);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_stay_in_their_folder() {
        for name in ["sodium-fabric-0.8.14+mc1.21.1.jar", "a b.zip", "..a.jar", "ü.jar"] {
            assert_eq!(name.parse::<FileName>().unwrap().as_str(), name);
        }
        for name in ["", ".", "..", "../a.jar", "/a", "a\\b.jar", "C:a.jar", "a\0", "a\nb"] {
            assert!(name.parse::<FileName>().is_err(), "{name:?}");
        }
    }
}
