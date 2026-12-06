// SPDX-License-Identifier: GPL-2.0-or-later
//! Ids, hashes, version and policy types shared by every crate. No I/O.

pub mod catalog;
pub mod game;
pub mod hash;
pub mod id;
pub mod lock;
pub mod number;
pub mod path;
pub mod policy;
pub mod predicate;
pub mod session;
pub mod size;
pub mod spec;

pub use catalog::*;
pub use game::{Family, GameRange, GameVersion, VersionKind};
pub use hash::{FileHash, Sha1Hash};
pub use id::{FileName, GameVersionId, ModKey, Source, VersionId};
pub use lock::*;
pub use number::{Number, NumberRange};
pub use path::{PackPath, overlap};
pub use policy::*;
pub use predicate::Predicate;
pub use session::{Session, Token};
pub use size::ByteSize;
pub use spec::*;

/// A string that doesn't parse as what it should be.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{value:?} is not a valid {what}")]
pub struct ParseError {
    pub what: &'static str,
    pub value: String,
}

impl ParseError {
    pub(crate) fn new(what: &'static str, value: &str) -> Self {
        Self { what, value: value.to_owned() }
    }
}

/// Serde through `Display` and `FromStr`.
macro_rules! serde_as_string {
    ($t:ty) => {
        impl serde::Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                <String as serde::Deserialize>::deserialize(d)?
                    .parse()
                    .map_err(serde::de::Error::custom)
            }
        }
    };
}
pub(crate) use serde_as_string;
