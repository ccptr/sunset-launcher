// SPDX-License-Identifier: GPL-2.0-or-later
use serde::{Deserialize, Serialize};
use sunset_mojang::{
    Argument, Coordinate, Extract, Library, LibraryDownloads, LibraryFile, VersionInfo,
};
use sunset_net::Checksum;

/// What a loader changes about a version of the game. It stays the same for the
/// same versions of both, so it can be kept, also for when there is no network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub main_class: String,
    pub game_arguments: Vec<String>,
    pub jvm_arguments: Vec<String>,
    pub libraries: Vec<ProfileLibrary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLibrary {
    pub name: Coordinate,
    pub url: String,
    pub checksum: Checksum,
    pub size: Option<u64>,
}

impl Profile {
    /// Changes the version to run with the loader. Its libraries come first, and
    /// replace other versions of the same ones. The id stays Mojang's.
    pub fn apply(&self, version: &mut VersionInfo) {
        let replaced = |l: &Library| self.libraries.iter().any(|ours| same(&ours.name, &l.name));
        version.libraries.retain(|l| !replaced(l));
        version.libraries.splice(0..0, self.libraries.iter().map(ProfileLibrary::library));
        version.main_class.clone_from(&self.main_class);
        version.arguments.game.extend(self.game_arguments.iter().map(|a| always(a)));
        version.arguments.jvm.extend(self.jvm_arguments.iter().map(|a| always(a)));
    }
}

/// Whether there can be only one of the two on the classpath.
fn same(a: &Coordinate, b: &Coordinate) -> bool {
    (&a.group, &a.artifact, &a.classifier) == (&b.group, &b.artifact, &b.classifier)
}

fn always(value: &str) -> Argument {
    Argument { values: vec![value.to_owned()], rules: Vec::new() }
}

impl ProfileLibrary {
    fn library(&self) -> Library {
        let file = LibraryFile {
            path: self.name.path(),
            url: self.url.clone(),
            checksum: self.checksum,
            size: self.size,
        };
        Library {
            name: self.name.clone(),
            downloads: LibraryDownloads { artifact: Some(file), ..Default::default() },
            natives: Default::default(),
            extract: Extract::default(),
            rules: Vec::new(),
        }
    }
}
