// SPDX-License-Identifier: GPL-2.0-or-later
//! What both kinds of pack have in their zips: an index in JSON, and folders of
//! files laid down in `game/` as they are.

use std::io::{self, Read, Seek};

use serde::de::DeserializeOwned;
use sunset_store::Store;
use sunset_types::{FileHash, FileName, PackPath, Side, overlap};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::{Entry, Error, Origin, Pack};

/// Where a server says its EULA was accepted, in capitals.
const EULA: &str = "EULA.TXT";
/// What a portable server has the launcher's files in (`sunset_instance::OURS`),
/// in capitals.
const OURS: &str = "SUNSET";
/// Longest index that is read.
const MAX_INDEX: u64 = 16 << 20;

/// The index `name`, read with `error` saying what is wrong with it.
pub(crate) fn json<T: DeserializeOwned, R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    error: fn(String) -> Error,
) -> Result<T, Error> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Err(Error::NoIndex),
        Err(e) => return Err(e.into()),
    };
    let mut json = Vec::new();
    let failed = |source| Error::Entry { name: name.to_owned(), source };
    entry.take(MAX_INDEX + 1).read_to_end(&mut json).map_err(failed)?;
    if json.len() as u64 > MAX_INDEX {
        return Err(error("too large".to_owned()));
    }
    serde_json::from_slice(&json).map_err(|e| error(e.to_string()))
}

/// Puts the files in the folders `prefixes` into the store and into `pack`, in
/// that order, so that a later folder's file replaces an earlier one's. They
/// may unpack to `limit` bytes in all.
pub(crate) fn read_folders<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    prefixes: &[&str],
    store: &Store,
    side: Side,
    limit: u64,
    pack: &mut Pack,
) -> Result<(), Error> {
    let mut left = limit;
    for prefix in prefixes {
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
    Ok(())
}

impl Pack {
    /// Adds a file, in place of one already at its path.
    pub(crate) fn put(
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

    /// Refuses two files in each other's place: both can't be installed, on
    /// some file systems at least.
    pub(crate) fn check_overlap(&self) -> Result<(), Error> {
        match overlap(self.files.iter().map(|f| &f.to)) {
            Some((a, b)) => Err(Error::Overlap(a.clone(), b.clone())),
            None => Ok(()),
        }
    }
}

pub(crate) fn replace<T>(list: &mut Vec<T>, new: T, same: impl Fn(&T) -> bool) {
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
