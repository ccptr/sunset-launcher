// SPDX-License-Identifier: GPL-2.0-or-later
//! Modrinth's `.mrpack`: `modrinth.index.json`, which lists files to download,
//! and the files in `overrides/`, then `client-overrides/` or
//! `server-overrides/`, whichever side is read.

use std::collections::BTreeMap;
use std::io::{self, Read, Seek};

use serde::Deserialize;
use sunset_store::Store;
use sunset_types::{FileHash, FileName, GameVersionId, Loader, PackPath, Side, overlap};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::{Entry, Error, MAX_UNPACKED, Origin, Pack, PackLoader};

const INDEX: &str = "modrinth.index.json";
/// Where a server says its EULA was accepted, in capitals.
const EULA: &str = "EULA.TXT";
/// What a portable server has the launcher's files in (`sunset_instance::OURS`),
/// in capitals.
const OURS: &str = "SUNSET";
/// Longest index that is read.
const MAX_INDEX: u64 = 16 << 20;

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
    let mut zip = ZipArchive::new(file)?;
    let index = read_index(&mut zip)?;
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

    let mut left = limit;
    for prefix in overrides(side) {
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let name = entry.name()?.into_owned();
            let Some(path) = name.strip_prefix(prefix) else { continue };
            if entry.is_dir() || path.is_empty() {
                continue;
            }
            if entry.is_symlink() {
                return Err(Error::Link(name));
            }
            let mut counted = Counted { inner: &mut entry, read: 0, limit: left };
            let hash = match store.import_from(&mut counted) {
                Ok(hash) => hash,
                Err(_) if counted.read > counted.limit => return Err(Error::TooLarge),
                Err(sunset_store::Error::Read(source)) => {
                    return Err(Error::Entry { name, source });
                }
                Err(e) => return Err(e.into()),
            };
            left -= counted.read;
            pack.put(side, path, hash, counted.read, Origin::Included, false)?;
        }
    }

    if let Some((a, b)) = overlap(pack.files.iter().map(|f| &f.to)) {
        return Err(Error::Overlap(a.clone(), b.clone()));
    }
    Ok(pack)
}

fn read_index<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Index, Error> {
    let entry = match zip.by_name(INDEX) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Err(Error::NoIndex),
        Err(e) => return Err(e.into()),
    };
    let mut json = Vec::new();
    let error = |source| Error::Entry { name: INDEX.to_owned(), source };
    entry.take(MAX_INDEX + 1).read_to_end(&mut json).map_err(error)?;
    if json.len() as u64 > MAX_INDEX {
        return Err(Error::Index("too large".to_owned()));
    }
    serde_json::from_slice(&json).map_err(|e| Error::Index(e.to_string()))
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

impl Pack {
    /// Adds a file, in place of one already at its path.
    fn put(
        &mut self,
        side: Side,
        path: &str,
        hash: FileHash,
        size: u64,
        origin: Origin,
        optional: bool,
    ) -> Result<(), Error> {
        let (first, rest) = path.split_once('/').unwrap_or((path, ""));
        if first.to_uppercase() == "MODS" {
            let jar = (!rest.contains('/') && rest.ends_with(".jar"))
                .then(|| rest.parse::<FileName>().ok())
                .flatten();
            match jar {
                Some(to) => {
                    let entry = Entry { to, hash, size, origin, optional };
                    let folded = entry.to.as_str().to_uppercase();
                    replace(&mut self.mods, entry, |m| m.to.as_str().to_uppercase() == folded);
                }
                None => self.left_out.push(path.to_owned()),
            }
            return Ok(());
        }
        if side == Side::Server && first.to_uppercase() == OURS {
            return Err(Error::Ours(path.to_owned()));
        }
        // Whoever runs the server accepts the EULA, not the pack.
        if side == Side::Server && rest.is_empty() && first.to_uppercase() == EULA {
            self.left_out.push(path.to_owned());
            return Ok(());
        }
        let to: PackPath = path.parse().map_err(|_| Error::Path(path.to_owned()))?;
        let folded = to.folded();
        replace(&mut self.files, Entry { to, hash, size, origin, optional }, |f| {
            f.to.folded() == folded
        });
        Ok(())
    }
}

fn replace<T>(list: &mut Vec<T>, new: T, same: impl Fn(&T) -> bool) {
    match list.iter_mut().find(|old| same(old)) {
        Some(old) => *old = new,
        None => list.push(new),
    }
}

/// Counts what is read, and stops after `limit` bytes.
struct Counted<R> {
    inner: R,
    read: u64,
    limit: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        if self.read > self.limit {
            return Err(io::Error::other("too large"));
        }
        Ok(n)
    }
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
