// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sunset_net::{Checksum, Download};

use crate::file::is_name;
use crate::{Arch, FilePath, Folder, Os, Platform, RemoteFile, Rule, allowed};

/// Names a library as Maven does: `group:artifact:version[:classifier][@extension]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Coordinate {
    pub group: String,
    pub artifact: String,
    pub version: String,
    pub classifier: Option<String>,
    /// `jar`, unless it says something else.
    pub extension: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} doesn't name a library")]
pub struct BadCoordinate(String);

impl Coordinate {
    /// Where it is in a Maven repository.
    pub fn path(&self) -> FilePath {
        let Self { artifact, version, extension, .. } = self;
        let group = self.group.replace('.', "/");
        let classifier = self.classifier.as_ref().map_or_else(String::new, |c| format!("-{c}"));
        let path =
            format!("{group}/{artifact}/{version}/{artifact}-{version}{classifier}.{extension}");
        path.try_into().expect("each part was checked")
    }
}

impl FromStr for Coordinate {
    type Err = BadCoordinate;

    fn from_str(s: &str) -> Result<Self, BadCoordinate> {
        let err = || BadCoordinate(s.to_owned());
        let (name, extension) = s.split_once('@').unwrap_or((s, "jar"));
        let parts: Vec<&str> = name.split(':').collect();
        let (group, artifact, version, classifier) = match parts[..] {
            [group, artifact, version] => (group, artifact, version, None),
            [group, artifact, version, classifier] => (group, artifact, version, Some(classifier)),
            _ => return Err(err()),
        };
        let mut names = group.split('.').chain([artifact, version, extension]).chain(classifier);
        if !names.all(is_name) {
            return Err(err());
        }
        Ok(Self {
            group: group.to_owned(),
            artifact: artifact.to_owned(),
            version: version.to_owned(),
            classifier: classifier.map(str::to_owned),
            extension: extension.to_owned(),
        })
    }
}

impl fmt::Display for Coordinate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.group, self.artifact, self.version)?;
        if let Some(classifier) = &self.classifier {
            write!(f, ":{classifier}")?;
        }
        match &*self.extension {
            "jar" => Ok(()),
            extension => write!(f, "@{extension}"),
        }
    }
}

impl<'de> Deserialize<'de> for Coordinate {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?.parse().map_err(serde::de::Error::custom)
    }
}

impl Serialize for Coordinate {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// A jar, or (before 1.19) the natives of one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Library {
    pub name: Coordinate,
    pub downloads: LibraryDownloads,
    /// Which of the classifiers has its natives, by system.
    #[serde(default)]
    pub natives: BTreeMap<String, String>,
    #[serde(default)]
    pub extract: Extract,
    #[serde(default)]
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryDownloads {
    pub artifact: Option<LibraryFile>,
    #[serde(default)]
    pub classifiers: BTreeMap<String, LibraryFile>,
}

/// Mojang gives the SHA-1 and size of its own. A loader's may have a SHA-512, or
/// no size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub path: FilePath,
    pub url: String,
    pub checksum: Checksum,
    pub size: Option<u64>,
}

impl LibraryFile {
    pub fn download(&self, folder: &Folder) -> Download {
        Download {
            urls: vec![self.url.clone()],
            to: self.place(folder),
            checksum: Some(self.checksum),
            size: self.size,
        }
    }

    pub fn place(&self, folder: &Folder) -> PathBuf {
        folder.library(&self.path)
    }
}

impl<'de> Deserialize<'de> for LibraryFile {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            path: FilePath,
            #[serde(flatten)]
            file: RemoteFile,
        }
        let Raw { path, file } = Raw::deserialize(d)?;
        let checksum = Checksum::Sha1(file.sha1);
        Ok(Self { path, url: file.url, checksum, size: Some(file.size) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Extract {
    /// Starts of paths.
    pub exclude: Vec<String>,
}

impl Default for Extract {
    fn default() -> Self {
        Self { exclude: vec!["META-INF/".to_owned()] }
    }
}

/// What a version uses on one platform.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Libraries<'a> {
    /// In order, without the client jar.
    pub classpath: Vec<&'a LibraryFile>,
    /// Jars to extract before launching. Versions since 1.19 have none: their
    /// natives are on the classpath, and libraries extract them themselves.
    pub natives: Vec<Native<'a>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Native<'a> {
    pub file: &'a LibraryFile,
    /// What in it isn't extracted: paths that start with one of these.
    pub exclude: &'a [String],
}

impl<'a> Libraries<'a> {
    pub(crate) fn new(all: &'a [Library], platform: &Platform) -> Self {
        let mut found = Self::default();
        // Before 1.19 a library with natives is listed twice, with the same jar.
        let mut seen = BTreeSet::new();
        for library in all.iter().filter(|l| allowed(&l.rules, platform, &[])) {
            found
                .classpath
                .extend(library.downloads.artifact.iter().filter(|f| seen.insert(&f.path)));
            let native = library.native(platform).filter(|f| seen.insert(&f.path));
            found
                .natives
                .extend(native.map(|file| Native { file, exclude: &library.extract.exclude }));
        }
        found
    }
}

impl Library {
    fn native(&self, platform: &Platform) -> Option<&LibraryFile> {
        self.downloads.classifiers.get(self.natives.get(platform.os.name())?)
    }

    /// Whether it is LWJGL's natives for the platform, without which no version
    /// starts. (Others that come with arm64 ones are used by some versions only.)
    pub(crate) fn is_lwjgl_for(&self, platform: &Platform) -> bool {
        let wanted = match (platform.os, platform.arch) {
            (Os::Linux, Arch::X86_64) => "natives-linux",
            (Os::Linux, Arch::Arm64) => "natives-linux-arm64",
            (Os::MacOs, Arch::X86_64) => "natives-macos",
            (Os::MacOs, Arch::Arm64) => "natives-macos-arm64",
            (Os::Windows, Arch::X86_64) => "natives-windows",
            (Os::Windows, Arch::Arm64) => "natives-windows-arm64",
        };
        let classifier = match self.native(platform) {
            Some(_) => self.natives.get(platform.os.name()),
            None => self.name.classifier.as_ref(),
        };
        self.name.group == "org.lwjgl"
            && self.name.artifact == "lwjgl"
            && classifier.is_some_and(|c| c == wanted)
            && allowed(&self.rules, platform, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates() {
        for (name, path) in [
            ("com.mojang:patchy:1.3.9", "com/mojang/patchy/1.3.9/patchy-1.3.9.jar"),
            (
                "org.lwjgl:lwjgl:3.3.1:natives-linux",
                "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar",
            ),
            ("a:b:1@zip", "a/b/1/b-1.zip"),
            ("a.c:b:1:x@txt", "a/c/b/1/b-1-x.txt"),
        ] {
            let coordinate: Coordinate = name.parse().unwrap();
            assert_eq!(coordinate.path().as_str(), path);
            assert_eq!(coordinate.to_string(), name);
        }
        for name in [
            "",
            "a",
            "a:b",
            "a:b:",
            ":b:1",
            "a:b:1:c:d",
            "a/..:b:1",
            "a..c:b:1",
            "a:..:1",
            "a:b:1@",
        ] {
            assert!(name.parse::<Coordinate>().is_err(), "{name}");
        }
    }
}
