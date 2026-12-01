// SPDX-License-Identifier: GPL-2.0-or-later
//! What Mojang publishes: which versions there are, what each one needs, and the
//! Java it runs on. It says what to download and where it goes; getting it there
//! is up to the caller.

mod assets;
mod file;
mod folder;
mod jar;
mod java;
mod library;
mod manifest;
mod platform;
mod rule;
mod version;

use sunset_net::{Client, Error};

pub use assets::{AssetIndex, AssetObject};
pub use file::{BadPath, FilePath, RemoteFile};
pub use folder::Folder;
pub use jar::{JarError, data_version};
pub use java::{
    JavaBuild, JavaBuildVersion, JavaDownloads, JavaEntry, JavaError, JavaFiles, JavaIndex,
};
pub use library::{
    BadCoordinate, Coordinate, Extract, Libraries, Library, LibraryDownloads, LibraryFile, Native,
};
pub use manifest::{Entry, Manifest};
pub use platform::{Arch, Os, Platform};
pub use rule::{Action, OsRule, Rule, VersionRange, allowed};
pub use version::{
    Argument, Arguments, AssetIndexFile, Downloads, JavaVersion, LogConfig, LogFile, Logging,
    VersionError, VersionInfo, select,
};

/// The two things that change. Everything else they lead to has a checksum, and
/// is downloaded like any other file.
#[derive(Debug, Clone)]
pub struct Mojang {
    net: Client,
    manifest: String,
    java: String,
}

impl Mojang {
    pub fn new(net: Client) -> Self {
        Self::with_urls(
            net,
            "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
            // It has had this address since 2020.
            "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json",
        )
    }

    /// With the version manifest and the list of Java runtimes somewhere else.
    pub fn with_urls(net: Client, manifest: &str, java: &str) -> Self {
        Self { net, manifest: manifest.to_owned(), java: java.to_owned() }
    }

    pub fn manifest(&self) -> Result<Manifest, Error> {
        self.net.get(&self.manifest)
    }

    pub fn java(&self) -> Result<JavaIndex, Error> {
        self.net.get(&self.java)
    }
}
