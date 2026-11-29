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
            Some(("modrinth", id)) => Ok(Self::Modrinth(id.to_owned())),
            Some(("curseforge", id)) => Ok(Self::CurseForge(id.to_owned())),
            Some(("local", hash)) => Ok(Self::Local(Box::new(hash.parse()?))),
            Some(_) => Err(ParseError::new("content key", s)),
        }
    }
}

serde_as_string!(ModKey);
