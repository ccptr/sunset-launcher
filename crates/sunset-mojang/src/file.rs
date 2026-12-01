// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sunset_net::{Checksum, Download};
use sunset_types::{FileName, ParseError, Sha1Hash};

/// A file Mojang serves. The same address always gives the same file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFile {
    pub url: String,
    pub sha1: Sha1Hash,
    pub size: u64,
}

impl RemoteFile {
    pub fn download(&self, to: PathBuf) -> Download {
        Download {
            urls: vec![self.url.clone()],
            to,
            checksum: Some(Checksum::Sha1(self.sha1)),
            size: Some(self.size),
        }
    }
}

/// A path with forward slashes that stays below the folder it's put in, on
/// every platform.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct FilePath(String);

impl FilePath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn below(&self, folder: &Path) -> PathBuf {
        self.0.split('/').fold(folder.to_owned(), |path, name| path.join(name))
    }
}

impl fmt::Display for FilePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a path isn't one.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{path:?} doesn't stay in its folder")]
pub struct BadPath {
    path: String,
}

impl TryFrom<String> for FilePath {
    type Error = BadPath;

    fn try_from(path: String) -> Result<Self, BadPath> {
        match path.split('/').all(is_name) {
            true => Ok(Self(path)),
            false => Err(BadPath { path }),
        }
    }
}

pub(crate) fn is_name(s: &str) -> bool {
    let name: Result<FileName, ParseError> = s.parse();
    name.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_in_their_folder() {
        for path in ["a", "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar", "jre.bundle/Contents/Home"] {
            let path = FilePath::try_from(path.to_owned()).unwrap();
            assert!(path.below(Path::new("x")).starts_with("x"));
        }
        for path in ["", "/", "/a", "a/", "a//b", "..", "a/../b", "./a", "a\\b", "C:/a", "a/\0"] {
            assert!(FilePath::try_from(path.to_owned()).is_err(), "{path:?}");
        }
    }
}
