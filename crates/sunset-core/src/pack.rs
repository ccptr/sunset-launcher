// SPDX-License-Identifier: GPL-2.0-or-later
//! A pack version's file, read into what resolving needs (ARCHITECTURE.md,
//! Reading packs).

use std::collections::BTreeMap;
use std::fmt::Display;

use jiff::Timestamp;
use sunset_net::Checksum;
use sunset_pack::{Entry, Origin, Pack};
use sunset_store::Store;
use sunset_types::{
    Channel, FileHash, Jar, ModKey, ModVersion, PackContents, PackFile, PackMod, Sides, VersionId,
};

use crate::OptionalFile;
use crate::catalog::{Fetch, stored_jar};
use crate::sources::Remote;

/// What an update keeps of a pack version besides its contents.
#[derive(Debug, Default)]
pub(crate) struct Notes {
    pub optional: Vec<OptionalFile>,
    /// What it has in `mods/` that isn't a jar there.
    pub left_out: Vec<String>,
}

pub(crate) struct Read {
    pub contents: PackContents,
    pub notes: Notes,
    /// Where to download what isn't in the pack's file, by its hash.
    pub fetch: Vec<(FileHash, Fetch)>,
}

/// `found` are the pack's jars that a platform knows. The others are keyed by
/// their hash.
pub(crate) fn read(store: &Store, pack: Pack, mut found: BTreeMap<FileHash, Remote>) -> Read {
    let mut read = Read {
        contents: PackContents {
            game: pack.game,
            loader: pack.loader,
            mods: Vec::new(),
            files: Vec::new(),
        },
        notes: Notes { optional: Vec::new(), left_out: pack.left_out },
        fetch: Vec::new(),
    };
    for entry in pack.mods {
        let jar = stored_jar(store, &entry.hash);
        let (key, version) = match found.remove(&entry.hash) {
            Some(remote) => {
                // The pack says what it's called.
                let file_name = Some(entry.to.clone());
                (
                    remote.key,
                    ModVersion { file: Some(entry.hash), file_name, jar, ..remote.version },
                )
            }
            None => (ModKey::Local(Box::new(entry.hash)), local(&entry, jar)),
        };
        read.note(&entry, key.to_string(), true);
        read.contents.mods.push(PackMod { key, version });
    }
    for entry in pack.files {
        read.note(&entry, entry.to.to_string(), false);
        read.contents.files.push(PackFile { path: entry.to, hash: entry.hash });
    }
    read
}

impl Read {
    fn note<P: Display>(&mut self, entry: &Entry<P>, id: String, is_mod: bool) {
        let name = entry.to.to_string();
        if let Origin::Download(urls) = &entry.origin {
            let urls = urls.clone();
            let checksum = Checksum::Sha512(entry.hash);
            let (page, size) = (None, entry.size);
            let fetch = Fetch { urls, page, name: name.clone(), size, checksum };
            self.fetch.push((entry.hash, fetch));
        }
        if entry.optional {
            self.notes.optional.push(OptionalFile { id, name, is_mod, on: true });
        }
    }
}

/// A jar no platform knows, which is its own only version. What it is comes
/// from the jar once it has been read.
fn local(entry: &Entry<sunset_types::FileName>, jar: Jar) -> ModVersion {
    ModVersion {
        id: VersionId::from(entry.hash.to_string()),
        number: jar.meta().map_or_else(String::new, |meta| meta.version.clone()),
        channel: Channel::Release,
        published: Timestamp::UNIX_EPOCH,
        game_versions: Vec::new(),
        loaders: Vec::new(),
        requires: Vec::new(),
        sides: Sides::default(),
        file: Some(entry.hash),
        file_name: Some(entry.to.clone()),
        manual_download: false,
        jar,
    }
}
