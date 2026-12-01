// SPDX-License-Identifier: GPL-2.0-or-later
use std::io::{Read, Seek};

use serde::Deserialize;
use zip::ZipArchive;
use zip::result::ZipError;

/// Longest `version.json` that is read. Real ones have less than 1 KiB.
const MAX_JSON: u64 = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum JarError {
    #[error("not a readable jar: {0}")]
    Zip(#[from] ZipError),
    #[error("version.json: {0}")]
    Json(#[from] serde_json::Error),
}

/// The data version of the worlds a client jar writes. Every one has had it
/// since 1.14.
pub fn data_version(client: impl Read + Seek) -> Result<i32, JarError> {
    #[derive(Deserialize)]
    struct Version {
        world_version: i32,
    }
    let mut zip = ZipArchive::new(client)?;
    let json = zip.by_name("version.json")?.take(MAX_JSON);
    let version: Version = serde_json::from_reader(json)?;
    Ok(version.world_version)
}
