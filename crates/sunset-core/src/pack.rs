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
    Channel, FileHash, Jar, ModKey, ModVersion, PackContents, PackFile, PackMod, PackPath, Side,
    Sides, VersionId, overlap,
};

use crate::catalog::{Fetch, known_version, stored_jar};
use crate::sources::Remote;
use crate::{Kind, OptionalFile, Sources};

/// What an update keeps of a pack version besides its contents.
#[derive(Debug, Default)]
pub(crate) struct Notes {
    pub optional: Vec<OptionalFile>,
    /// What it has in `mods/` that isn't a jar there.
    pub left_out: Vec<String>,
    /// What it names on CurseForge that is neither a mod, a resource pack nor a
    /// shader pack (a world, a data pack), by file name.
    pub unsupported: Vec<String>,
}

pub(crate) struct Read {
    pub contents: PackContents,
    pub notes: Notes,
    /// Where to download what isn't in the pack's file, by its hash.
    pub fetch: Vec<(FileHash, Fetch)>,
    /// Where to download what it names on CurseForge whose SHA-512 isn't known
    /// yet, by its project and file.
    pub unhashed: Vec<((ModKey, VersionId), Fetch)>,
    /// Its files outside `mods/` whose SHA-512s aren't known yet. They go in
    /// `contents` once they are.
    pub waiting: Vec<Waiting>,
}

/// A file of a pack's, from CurseForge, that is downloaded before the pack can
/// be installed: what it installs is kept by hash.
#[derive(Debug, Clone)]
pub(crate) struct Waiting {
    pub path: PackPath,
    pub key: ModKey,
    pub id: VersionId,
}

/// Looks up what a pack names: its jars by their contents, and what it lists
/// on CurseForge by id. The jars no platform knows are keyed by their hash. The inner `Err` says why the pack version
/// can't be installed.
pub(crate) fn look_up(
    sources: &dyn Sources,
    store: &Store,
    side: Side,
    pack: Pack,
) -> Result<Result<Read, String>, sunset_net::Error> {
    let jars: Vec<FileHash> = pack.mods.iter().map(|m| m.hash).collect();
    let found = match jars.is_empty() {
        true => BTreeMap::new(),
        false => sources.versions_by_file(store, &jars)?,
    };
    let ids: Vec<(ModKey, VersionId)> =
        pack.listed.iter().map(|l| (l.project.clone(), l.file.clone())).collect();
    let listed = match ids.is_empty() {
        true => Vec::new(),
        false => sources.files_by_id(&ids)?,
    };
    Ok(read(store, side, pack, found, listed))
}

/// `found` are the pack's jars that a platform knows, and `listed` the files
/// it names on CurseForge.
fn read(
    store: &Store,
    side: Side,
    pack: Pack,
    mut found: BTreeMap<FileHash, Remote>,
    mut listed: Vec<(Kind, Remote)>,
) -> Result<Read, String> {
    let mut read = Read {
        contents: PackContents {
            game: pack.game,
            loader: pack.loader,
            mods: Vec::new(),
            files: Vec::new(),
        },
        notes: Notes { left_out: pack.left_out, ..Notes::default() },
        fetch: Vec::new(),
        unhashed: Vec::new(),
        waiting: Vec::new(),
    };
    for entry in pack.mods {
        let jar = stored_jar(store, &entry.hash);
        let (key, version) = match found.remove(&entry.hash) {
            Some(remote) => {
                // The pack brings it, and says what it's called.
                let version = ModVersion {
                    file: Some(entry.hash),
                    file_name: Some(entry.to.clone()),
                    manual_download: false,
                    jar,
                    ..remote.version
                };
                (remote.key, version)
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

    // What it has inside it goes over what it names, as Modrinth's overrides
    // do, and of two it names with one file name, the first is installed.
    for named in pack.listed {
        let at =
            listed.iter().position(|(_, r)| r.key == named.project && r.version.id == named.file);
        let Some(at) = at else {
            return Err(format!(
                "CurseForge no longer has the file {} of {} that it names",
                named.file, named.project
            ));
        };
        let (kind, remote) = listed.swap_remove(at);
        let name = remote.file.name.clone();
        let at = (remote.key.clone(), remote.version.id.clone());
        let folder = match kind {
            Kind::Mod => {
                let folded = name.as_str().to_uppercase();
                let mut names =
                    read.contents.mods.iter().filter_map(|m| m.version.file_name.as_ref());
                if names.any(|n| n.as_str().to_uppercase() == folded) {
                    continue;
                }
                if named.optional {
                    let (id, name) = (at.0.to_string(), name.to_string());
                    read.notes.optional.push(OptionalFile { id, name, is_mod: true, on: true });
                }
                let (version, fetch) = known_version(store, remote, true);
                match version.file {
                    Some(hash) => read.fetch.push((hash, fetch)),
                    None => read.unhashed.push((at.clone(), fetch)),
                }
                read.contents.mods.push(PackMod { key: at.0, version });
                continue;
            }
            // A server has none.
            Kind::ResourcePack | Kind::ShaderPack if side == Side::Server => continue,
            Kind::ResourcePack => "resourcepacks",
            Kind::ShaderPack => "shaderpacks",
            Kind::Modpack | Kind::Other => {
                read.notes.unsupported.push(name.to_string());
                continue;
            }
        };
        let path: PackPath = format!("{folder}/{name}")
            .parse()
            .map_err(|_| format!("it puts {name:?} in {folder}/, where not every system can"))?;
        let folded = path.folded();
        let taken =
            read.contents.files.iter().map(|f| &f.path).chain(read.waiting.iter().map(|w| &w.path));
        if taken.into_iter().any(|p| p.folded() == folded) {
            continue;
        }
        if named.optional {
            let (id, name) = (path.to_string(), path.to_string());
            read.notes.optional.push(OptionalFile { id, name, is_mod: false, on: true });
        }
        let (version, fetch) = known_version(store, remote, false);
        match version.file {
            Some(hash) => {
                read.fetch.push((hash, fetch));
                read.contents.files.push(PackFile { path, hash });
            }
            None => {
                read.unhashed.push((at.clone(), fetch));
                read.waiting.push(Waiting { path, key: at.0, id: at.1 });
            }
        }
    }
    let paths = read.contents.files.iter().map(|f| &f.path);
    if let Some((a, b)) = overlap(paths.chain(read.waiting.iter().map(|w| &w.path))) {
        return Err(format!("its {a} and {b} are in each other's place"));
    }
    Ok(read)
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
