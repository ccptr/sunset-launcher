// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use sunset_net::{Checksum, Download};
use sunset_types::Sha1Hash;

use crate::Folder;

const RESOURCES: &str = "https://resources.download.minecraft.net";

/// The sounds, languages and so on that a version uses.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AssetIndex {
    /// By the name the game has for each, which isn't where it's stored.
    pub objects: BTreeMap<String, AssetObject>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct AssetObject {
    pub hash: Sha1Hash,
    pub size: u64,
}

impl AssetIndex {
    pub fn parse(json: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(json)
    }

    /// Each file once, though several names can have the same one.
    pub fn files(&self) -> BTreeSet<AssetObject> {
        self.objects.values().copied().collect()
    }
}

impl AssetObject {
    pub fn download(&self, folder: &Folder) -> Download {
        let hash = self.hash.to_string();
        Download {
            urls: vec![format!("{RESOURCES}/{}/{hash}", &hash[..2])],
            to: folder.asset(&self.hash),
            checksum: Some(Checksum::Sha1(self.hash)),
            size: Some(self.size),
        }
    }
}
