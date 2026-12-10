// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sunset_mojang::Coordinate;
use sunset_net::{Checksum, Client, Error, encode};
use sunset_types::{FileHash, FileName, GameVersionId, LoaderVersion, Sha1Hash, Side};

use crate::{LoaderError, Profile, ProfileLibrary};

const META: &str = "https://meta.fabricmc.net/v2";
/// Where a library is that doesn't say.
const MOJANG: &str = "https://libraries.minecraft.net/";

/// Fabric's meta API. It names game versions as Mojang does.
#[derive(Debug, Clone)]
pub struct Fabric {
    net: Client,
    base: String,
}

/// Which versions of Fabric Loader there are. Each runs, as far as Fabric says,
/// on every game version it supports at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricVersions {
    /// Newest first.
    loaders: Vec<LoaderVersion>,
    games: BTreeSet<GameVersionId>,
}

impl FabricVersions {
    /// `loaders` newest first, each running on every one of `games`.
    pub fn new(loaders: Vec<LoaderVersion>, games: BTreeSet<GameVersionId>) -> Self {
        Self { loaders, games }
    }

    /// Those for a game version, newest first. None if it isn't supported (yet).
    pub fn for_game(&self, game: &GameVersionId) -> &[LoaderVersion] {
        match self.games.contains(game) {
            true => &self.loaders,
            false => &[],
        }
    }

    /// Whether there is a loader `version`, for any game version.
    pub fn has(&self, version: &str) -> bool {
        self.loaders.iter().any(|loader| loader.version == version)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProfile {
    inherits_from: GameVersionId,
    main_class: String,
    arguments: RawArguments,
    libraries: Vec<RawLibrary>,
}

#[derive(Deserialize)]
struct RawArguments {
    #[serde(default)]
    game: Vec<String>,
    #[serde(default)]
    jvm: Vec<String>,
}

/// Fabric Loader and the intermediary mappings have no checksum. Up to Loader
/// 0.14.25 the other libraries may not have one either.
#[derive(Deserialize)]
struct RawLibrary {
    name: Coordinate,
    url: Option<String>,
    sha512: Option<String>,
    sha1: Option<String>,
    size: Option<u64>,
}

impl Fabric {
    pub fn new(net: Client) -> Self {
        Self::with_base(net, META)
    }

    /// With the API somewhere else. Libraries are where it says they are.
    pub fn with_base(net: Client, base: &str) -> Self {
        Self { net, base: base.to_owned() }
    }

    /// Every version, in two short lists. Asked about one game version, Fabric
    /// answers with the same loaders, but in 600 KB.
    pub fn versions(&self) -> Result<FabricVersions, Error> {
        #[derive(Deserialize)]
        struct Game {
            version: GameVersionId,
        }
        let games: Vec<Game> = self.net.get(&format!("{}/versions/game", self.base))?;
        let loaders = self.net.get(&format!("{}/versions/loader", self.base))?;
        Ok(FabricVersions { loaders, games: games.into_iter().map(|g| g.version).collect() })
    }

    /// What a loader version changes about a game version, on one side. `None`
    /// if there is no such version of one of them. Checksums the profile doesn't
    /// have are fetched from beside the files.
    pub fn profile(
        &self,
        game: &GameVersionId,
        loader: &str,
        side: Side,
    ) -> Result<Option<Profile>, LoaderError> {
        // Nothing else is put in a URL's path.
        if [game.as_str(), loader].iter().any(|s| s.parse::<FileName>().is_err()) {
            return Ok(None);
        }
        let (name, version) = (encode(game.as_str()), encode(loader));
        // The same libraries, and another class to start.
        let kind = match side {
            Side::Client => "profile",
            Side::Server => "server",
        };
        let url = format!("{}/versions/loader/{name}/{version}/{kind}/json", self.base);
        let raw: RawProfile = match self.net.get(&url) {
            // What it answers for a version it doesn't have.
            Err(Error::Status { code: 400 | 404, .. }) => return Ok(None),
            answer => answer?,
        };
        if raw.inherits_from != *game {
            return Err(LoaderError::OtherGame { url, got: raw.inherits_from.to_string() });
        }
        let libraries: Result<Vec<_>, _> =
            raw.libraries.into_iter().map(|l| self.library(l)).collect();
        Ok(Some(Profile {
            main_class: raw.main_class,
            game_arguments: raw.arguments.game,
            jvm_arguments: raw.arguments.jvm,
            libraries: libraries?,
        }))
    }

    fn library(&self, raw: RawLibrary) -> Result<ProfileLibrary, LoaderError> {
        let base = raw.url.as_deref().unwrap_or(MOJANG);
        let path = raw.name.path();
        // `1.14 Pre-Release 1` has spaces, and is part of intermediary's path.
        let path: Vec<String> = path.as_str().split('/').map(|s| encode(s).to_string()).collect();
        let url = format!("{}/{}", base.trim_end_matches('/'), path.join("/"));
        let checksum = match (&raw.sha512, &raw.sha1) {
            (Some(hex), _) => sha512(&url, hex)?,
            (None, Some(hex)) => sha1(&url, hex)?,
            (None, None) => self.checksum(&url)?,
        };
        Ok(ProfileLibrary { name: raw.name, url, checksum, size: raw.size })
    }

    /// A file's checksum, from the file beside it that has it. Old ones only
    /// have a SHA-1.
    fn checksum(&self, url: &str) -> Result<Checksum, LoaderError> {
        let beside = format!("{url}.sha512");
        match self.net.text(&beside) {
            Ok(text) => sha512(&beside, &text),
            Err(e) if e.is_not_found() => {
                let beside = format!("{url}.sha1");
                sha1(&beside, &self.net.text(&beside)?)
            }
            Err(e) => Err(e.into()),
        }
    }
}

fn sha512(url: &str, text: &str) -> Result<Checksum, LoaderError> {
    let hash = FileHash::from_hex(hex(text));
    hash.map(Checksum::Sha512).map_err(|_| LoaderError::BadChecksum { url: url.to_owned() })
}

fn sha1(url: &str, text: &str) -> Result<Checksum, LoaderError> {
    let hash: Result<Sha1Hash, _> = hex(text).parse();
    hash.map(Checksum::Sha1).map_err(|_| LoaderError::BadChecksum { url: url.to_owned() })
}

/// The checksum in a file that may also name what it is of.
fn hex(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default()
}
