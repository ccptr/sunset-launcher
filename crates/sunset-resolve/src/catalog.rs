// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::BTreeMap;

use sunset_types::{
    GameVersion, GameVersionId, Loader, LoaderVersion, ModKey, ModVersion, PackVersion,
};

/// What exists, as far as is known. Includes the versions the lock names even
/// if their platform no longer lists them.
pub trait Catalog {
    /// In manifest order: newest first.
    fn game_versions(&self) -> &[GameVersion];
    /// Newest first.
    fn loader_versions(&self, loader: Loader, game: &GameVersionId) -> &[LoaderVersion];
    /// Mods, resource packs and shader packs, in any order.
    fn mod_versions(&self, key: &ModKey) -> &[ModVersion];
    fn pack_versions(&self, key: &ModKey) -> &[PackVersion];
}

/// A catalog held in memory.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub games: Vec<GameVersion>,
    pub loaders: BTreeMap<(Loader, GameVersionId), Vec<LoaderVersion>>,
    pub mods: BTreeMap<ModKey, Vec<ModVersion>>,
    pub packs: BTreeMap<ModKey, Vec<PackVersion>>,
}

impl Catalog for Snapshot {
    fn game_versions(&self) -> &[GameVersion] {
        &self.games
    }

    fn loader_versions(&self, loader: Loader, game: &GameVersionId) -> &[LoaderVersion] {
        self.loaders.get(&(loader, game.clone())).map_or(&[], Vec::as_slice)
    }

    fn mod_versions(&self, key: &ModKey) -> &[ModVersion] {
        self.mods.get(key).map_or(&[], Vec::as_slice)
    }

    fn pack_versions(&self, key: &ModKey) -> &[PackVersion] {
        self.packs.get(key).map_or(&[], Vec::as_slice)
    }
}
