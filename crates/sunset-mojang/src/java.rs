// SPDX-License-Identifier: GPL-2.0-or-later
//! The Java runtimes Mojang provides, which are lists of files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sunset_net::Download;
use sunset_types::FileName;

use crate::{Arch, FilePath, Os, Platform, RemoteFile};

/// Every runtime, by platform and component. Written as it's read, so that it can
/// be kept for when there is no network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JavaIndex(BTreeMap<String, BTreeMap<String, Vec<JavaBuild>>>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaBuild {
    pub version: JavaBuildVersion,
    /// The list of its files.
    pub manifest: RemoteFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaBuildVersion {
    /// `25.0.5.1-1`
    pub name: String,
}

impl JavaIndex {
    /// `None` if Mojang has none, as for Linux on arm64.
    pub fn find(&self, platform: &Platform, component: &FileName) -> Option<&JavaBuild> {
        let platform = match (platform.os, platform.arch) {
            (Os::Linux, Arch::X86_64) => "linux",
            (Os::Linux, Arch::Arm64) => "linux-arm64",
            (Os::MacOs, Arch::X86_64) => "mac-os",
            (Os::MacOs, Arch::Arm64) => "mac-os-arm64",
            (Os::Windows, Arch::X86_64) => "windows-x64",
            (Os::Windows, Arch::Arm64) => "windows-arm64",
        };
        self.0.get(platform)?.get(component.as_str())?.first()
    }
}

/// What a runtime consists of. Put in a folder, nothing in it ends up or points
/// outside of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JavaFiles(BTreeMap<FilePath, JavaEntry>);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum JavaEntry {
    Directory,
    File {
        downloads: JavaDownloads,
        #[serde(default)]
        executable: bool,
    },
    /// A symbolic link.
    Link {
        target: String,
    },
}

/// Most files are also there compressed with LZMA, which isn't used.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JavaDownloads {
    pub raw: RemoteFile,
}

#[derive(Debug, thiserror::Error)]
pub enum JavaError {
    #[error("not a Java runtime's file list: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the Java runtime has a link to {target:?} at {path}, which may lead out of it")]
    Link { path: FilePath, target: String },
    #[error("the Java runtime has {path} inside something that isn't a folder")]
    NotFolder { path: FilePath },
}

impl JavaFiles {
    pub fn parse(json: &[u8]) -> Result<Self, JavaError> {
        #[derive(Deserialize)]
        struct Raw {
            files: BTreeMap<FilePath, JavaEntry>,
        }
        let Raw { files } = serde_json::from_slice(json)?;
        // Some file systems ignore case.
        let folded = |path: &str| path.to_lowercase();
        let others = files.iter().filter(|(_, entry)| **entry != JavaEntry::Directory);
        let others: BTreeSet<String> = others.map(|(path, _)| folded(path.as_str())).collect();
        for (path, entry) in &files {
            // So that no file is written through a link.
            let mut parents = path.as_str().match_indices('/').map(|(i, _)| &path.as_str()[..i]);
            if parents.any(|parent| others.contains(&folded(parent))) {
                return Err(JavaError::NotFolder { path: path.clone() });
            }
            if let JavaEntry::Link { target } = entry
                && !stays(path, target)
            {
                return Err(JavaError::Link { path: path.clone(), target: target.clone() });
            }
        }
        Ok(Self(files))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&FilePath, &JavaEntry)> {
        self.0.iter()
    }

    pub fn downloads(&self, folder: &Path) -> Vec<Download> {
        let files = self.0.iter().filter_map(|(path, entry)| match entry {
            JavaEntry::File { downloads, .. } => Some(downloads.raw.download(path.below(folder))),
            JavaEntry::Directory | JavaEntry::Link { .. } => None,
        });
        files.collect()
    }

    /// The `java` in it, if there is one.
    pub fn java(&self, folder: &Path) -> Option<PathBuf> {
        let usual = ["bin/java", "bin/java.exe", "jre.bundle/Contents/Home/bin/java"];
        let found = self.0.iter().find(|(path, entry)| {
            matches!(entry, JavaEntry::File { .. }) && usual.contains(&path.as_str())
        });
        found.map(|(path, _)| path.below(folder))
    }
}

/// Whether a link's target stays in the folder. `..` only at its start: after
/// another link, it would go up from where that one leads.
fn stays(path: &FilePath, target: &str) -> bool {
    let mut rest = target;
    let mut up = 0;
    while let Some(after) = rest.strip_prefix("../") {
        (rest, up) = (after, up + 1);
    }
    let depth = path.as_str().matches('/').count();
    up <= depth && FilePath::try_from(rest.to_owned()).is_ok()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn parse(files: Value) -> Result<JavaFiles, JavaError> {
        JavaFiles::parse(json!({ "files": files }).to_string().as_bytes())
    }

    fn link(target: &str) -> Value {
        json!({ "type": "link", "target": target })
    }

    #[test]
    fn links_stay_in_the_runtime() {
        for (path, target) in [
            ("a", "b"),
            ("legal/java.compiler/LICENSE", "../java.base/LICENSE"),
            ("a/b/c", "../../d"),
        ] {
            assert!(parse(json!({ path: link(target) })).is_ok(), "{path} -> {target}");
        }
        for (path, target) in [
            ("a", ".."),
            ("a", "../b"),
            ("a/b", "../../c"),
            ("a/b", "c/../d"),
            ("a/b", "../.."),
            ("a", "/etc/passwd"),
            ("a", ""),
            ("a", "C:/b"),
            ("a", "..\\b"),
        ] {
            let result = parse(json!({ path: link(target) }));
            assert!(matches!(result, Err(JavaError::Link { .. })), "{path} -> {target}");
        }
    }

    #[test]
    fn nothing_is_put_through_a_link() {
        let directory = json!({ "type": "directory" });
        assert!(parse(json!({ "a": directory, "a/b": directory, "a/b/c": link("d") })).is_ok());
        for path in ["a/c", "a/c/d", "A/c"] {
            let through = parse(json!({ "a": link("b"), path: directory }));
            assert!(matches!(through, Err(JavaError::NotFolder { .. })), "{path}");
        }
    }

    #[test]
    fn paths_stay_in_the_runtime() {
        for path in ["/a", "../a", "a/../../b", "a\\b", ""] {
            let result = parse(json!({ path: { "type": "directory" } }));
            assert!(matches!(result, Err(JavaError::Json(_))), "{path}");
        }
        let unknown = parse(json!({ "a": { "type": "socket" } }));
        assert!(matches!(unknown, Err(JavaError::Json(_))));
    }
}
