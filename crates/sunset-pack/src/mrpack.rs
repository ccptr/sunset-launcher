// SPDX-License-Identifier: GPL-2.0-or-later
//! Modrinth's `.mrpack`: `modrinth.index.json`, which lists files to download,
//! and the files in `overrides/`, then `client-overrides/` or
//! `server-overrides/`, whichever side is read.

use std::collections::BTreeMap;
use std::io::{Read, Seek};

use serde::Deserialize;
use sunset_store::Store;
use sunset_types::{FileHash, GameVersionId, Loader, Side};
use zip::ZipArchive;

use crate::inside::{json, read_folders};
use crate::{Error, MAX_UNPACKED, Origin, Pack, PackLoader};

pub(crate) const INDEX: &str = "modrinth.index.json";

/// In the order they're laid down: a later one's file replaces an earlier's.
fn overrides(side: Side) -> [&'static str; 2] {
    match side {
        Side::Client => ["overrides/", "client-overrides/"],
        Side::Server => ["overrides/", "server-overrides/"],
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u32,
    game: String,
    version_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    files: Vec<IndexFile>,
    #[serde(default)]
    dependencies: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexFile {
    path: String,
    hashes: BTreeMap<String, String>,
    env: Option<Env>,
    #[serde(default)]
    downloads: Vec<String>,
    file_size: u64,
}

#[derive(Deserialize)]
struct Env {
    #[serde(default)]
    client: Need,
    #[serde(default)]
    server: Need,
}

impl Env {
    fn on(&self, side: Side) -> Need {
        match side {
            Side::Client => self.client,
            Side::Server => self.server,
        }
    }
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Need {
    #[default]
    Required,
    Optional,
    Unsupported,
}

/// Reads a `.mrpack` for one side, putting the files it has inside it for that
/// side into the store.
pub fn read_mrpack(file: impl Read + Seek, store: &Store, side: Side) -> Result<Pack, Error> {
    read(file, store, side, MAX_UNPACKED)
}

fn read(file: impl Read + Seek, store: &Store, side: Side, limit: u64) -> Result<Pack, Error> {
    read_from(&mut ZipArchive::new(file)?, store, side, limit)
}

pub(crate) fn read_from<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    store: &Store,
    side: Side,
    limit: u64,
) -> Result<Pack, Error> {
    let index: Index = json(zip, INDEX, Error::Index)?;
    if index.format_version != 1 {
        return Err(Error::Format(index.format_version));
    }
    if index.game != "minecraft" {
        return Err(Error::NotMinecraft(index.game));
    }
    let (game, loader) = dependencies(index.dependencies)?;
    let mut pack = Pack {
        name: index.name,
        version: index.version_id,
        game,
        loader,
        mods: Vec::new(),
        files: Vec::new(),
        listed: Vec::new(),
        left_out: Vec::new(),
    };

    for file in index.files {
        let need = file.env.map_or(Need::Required, |e| e.on(side));
        if need == Need::Unsupported {
            continue;
        }
        let hash = file.hashes.get("sha512").ok_or_else(|| Error::NoSha512(file.path.clone()))?;
        let hash = FileHash::from_hex(hash).map_err(|e| Error::Index(e.to_string()))?;
        if file.downloads.is_empty() {
            return Err(Error::NoDownload(file.path));
        }
        if let Some(url) = file.downloads.iter().find(|u| !u.starts_with("https://")) {
            return Err(Error::NotHttps { path: file.path, url: url.clone() });
        }
        let origin = Origin::Download(file.downloads);
        let optional = need == Need::Optional;
        pack.put(side, &file.path, hash, file.file_size, origin, optional)?;
    }

    read_folders(zip, &overrides(side), store, side, limit, &mut pack)?;
    pack.check_overlap()?;
    Ok(pack)
}

/// The game version, and the loader if there is one.
fn dependencies(
    dependencies: BTreeMap<String, String>,
) -> Result<(GameVersionId, Option<PackLoader>), Error> {
    let mut game = None;
    let mut loader = None;
    for (name, version) in dependencies {
        let kind = match name.as_str() {
            "minecraft" => {
                game = Some(GameVersionId::from(version));
                continue;
            }
            "fabric-loader" => Loader::Fabric,
            "neoforge" => Loader::NeoForge,
            _ => return Err(Error::Loader(name)),
        };
        if loader.replace(PackLoader { kind, version }).is_some() {
            return Err(Error::Loaders);
        }
    }
    Ok((game.ok_or(Error::NoGame)?, loader))
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::write::{SimpleFileOptions, ZipWriter};

    use super::*;

    #[test]
    fn stops_at_the_limit() {
        let dir = std::env::temp_dir().join(format!("sunset-pack-limit-{}", std::process::id()));
        let store = Store::open(&dir).unwrap();
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let index = r#"{"formatVersion":1,"game":"minecraft","versionId":"1","dependencies":{"minecraft":"1.21.1"}}"#;
        let options = SimpleFileOptions::default();
        zip.start_file(INDEX, options).unwrap();
        zip.write_all(index.as_bytes()).unwrap();
        for name in ["overrides/a", "overrides/b"] {
            zip.start_file(name, options).unwrap();
            zip.write_all(&[0; 600]).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let read = |limit| read(Cursor::new(bytes.clone()), &store, Side::Client, limit);
        assert_eq!(read(1200).unwrap().files.len(), 2);
        assert!(matches!(read(1199), Err(Error::TooLarge)));
        assert!(matches!(read(500), Err(Error::TooLarge)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
