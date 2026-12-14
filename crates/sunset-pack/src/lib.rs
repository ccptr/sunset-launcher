// SPDX-License-Identifier: GPL-2.0-or-later
//! Modpack files, read into what a pack version installs on a client or on a
//! server: Modrinth's `.mrpack` and CurseForge's zips, into the same model.

mod curseforge;
mod inside;
mod mrpack;

use std::fs::File;
use std::io::{self, BufReader, Read, Seek};

pub use curseforge::read_curseforge;
pub use mrpack::read_mrpack;
use serde::{Deserialize, Serialize};
use sunset_store::{Health, Store};
pub use sunset_types::PackLoader;
use sunset_types::{FileHash, FileName, GameVersionId, ModKey, PackPath, Side, VersionId};
use zip::ZipArchive;
use zip::result::ZipError;

/// What one version of a pack installs on one side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pack {
    pub name: String,
    /// The pack's own version string.
    pub version: String,
    pub game: GameVersionId,
    /// None for a vanilla pack.
    pub loader: Option<PackLoader>,
    /// The jars it puts in `mods/`, by file name.
    pub mods: Vec<Entry<FileName>>,
    /// Everything else, by where it goes in `game/`.
    pub files: Vec<Entry<PackPath>>,
    /// What it names on CurseForge, which only CurseForge can say more about:
    /// what each is, where it goes, and its hash.
    pub listed: Vec<Listed>,
    /// What it has that is left out, by its path in the pack:
    /// - in `mods/`, what isn't a jar there, such as a folder or a readme. The
    ///   loader wouldn't read it, and `mods/` is the launcher's.
    /// - on a server, `eula.txt`, as only whoever runs the server accepts the
    ///   EULA.
    pub left_out: Vec<String>,
}

/// A file a pack installs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry<P> {
    pub to: P,
    pub hash: FileHash,
    pub size: u64,
    pub origin: Origin,
    /// The pack lets the player go without it.
    pub optional: bool,
}

/// A file of a project on CurseForge, as a CurseForge pack names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub project: ModKey,
    pub file: VersionId,
    /// The pack lets the player go without it.
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Origin {
    /// To be downloaded from any of these, in order.
    Download(Vec<String>),
    /// It was in the pack's file, and is in the store now.
    Included,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a readable pack: {0}")]
    Zip(#[from] ZipError),
    #[error("it has neither a modrinth.index.json nor a manifest.json")]
    NoIndex,
    #[error("modrinth.index.json: {0}")]
    Index(String),
    #[error("manifest.json: {0}")]
    Manifest(String),
    #[error("its format is version {0}, which this launcher doesn't know")]
    Format(u32),
    #[error("it's for {0:?}, not Minecraft")]
    NotMinecraft(String),
    #[error("it doesn't say which Minecraft it's for")]
    NoGame,
    #[error("it needs {0}, which this launcher can't install")]
    Loader(String),
    #[error("it names more than one loader")]
    Loaders,
    #[error("it puts a file at {0:?}, outside the instance or where not every system can")]
    Path(String),
    #[error("{0} has no SHA-512")]
    NoSha512(String),
    #[error("{path} would be downloaded from {url:?}, which isn't HTTPS")]
    NotHttps { path: String, url: String },
    #[error("{0} has nowhere to be downloaded from")]
    NoDownload(String),
    /// On a server, which may be portable, and has the launcher's files there.
    #[error("it puts {0:?} in sunset/, which is the launcher's on a server")]
    Ours(String),
    #[error("{0} is a link")]
    Link(String),
    /// Both can't be installed, on some file systems at least.
    #[error("its {0} and {1} are in each other's place")]
    Overlap(PackPath, PackPath),
    #[error("it unpacks to more than {} GiB", MAX_UNPACKED >> 30)]
    TooLarge,
    #[error("{name}: {source}")]
    Entry { name: String, source: io::Error },
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    /// Why it couldn't be read before, which was kept.
    #[error("{0}")]
    Before(String),
}

impl Error {
    /// The pack's own fault, as opposed to the disk's or the store's: reading
    /// it again would fail the same way.
    fn is_the_packs(&self) -> bool {
        !matches!(self, Self::Store(_) | Self::Entry { .. } | Self::Zip(ZipError::Io(_)))
    }
}

/// Raised when packs are read differently, so that they are read again.
const PACK_FORMAT: u32 = 3;

/// What reading a pack came to, as kept in the store.
#[derive(Serialize, Deserialize)]
enum Kept<P> {
    Read(P),
    Unreadable(String),
}

/// What a pack in the store was read into before for this side. `None` if it
/// wasn't, or was read differently, or the files it has inside it are no longer
/// all in the store.
pub fn read_before(store: &Store, hash: &FileHash, side: Side) -> Option<Result<Pack, Error>> {
    match store.derived(kind(side), hash, PACK_FORMAT)? {
        Kept::Read(pack) => {
            let pack: Pack = pack;
            let mods = pack.mods.iter().map(|m| (&m.origin, &m.hash));
            let mut all = mods.chain(pack.files.iter().map(|f| (&f.origin, &f.hash)));
            let there =
                all.all(|(origin, hash)| *origin != Origin::Included || store.contains(hash));
            there.then_some(Ok(pack))
        }
        Kept::Unreadable(why) => Some(Err(Error::Before(why))),
    }
}

/// Reads a pack in the store once for each side: what it says, or why it can't
/// be read, is kept, so later this is [`read_before`].
pub fn read_stored(store: &Store, hash: &FileHash, side: Side) -> Result<Pack, Error> {
    if let Some(read) = read_before(store, hash, side) {
        return read;
    }
    // Or a damaged one's contents would be kept under this hash.
    match store.check(hash)? {
        Health::Good => {}
        Health::Missing => return Err(sunset_store::Error::Missing { hash: *hash }.into()),
        Health::Damaged => return Err(sunset_store::Error::Damaged { hash: *hash }.into()),
    }
    let path = store.path(hash);
    let file = File::open(&path).map_err(|source| sunset_store::Error::File { path, source })?;
    let read = read_pack(BufReader::new(file), store, side);
    let kind = kind(side);
    match &read {
        Ok(pack) => store.keep_derived(kind, hash, PACK_FORMAT, &Kept::Read(pack)),
        Err(e) if e.is_the_packs() => {
            store.keep_derived(kind, hash, PACK_FORMAT, &Kept::<()>::Unreadable(e.to_string()));
        }
        Err(_) => {}
    }
    read
}

/// Reads a pack of either kind for one side, as [`read_mrpack`] or
/// [`read_curseforge`] does, by the index it has.
pub fn read_pack(file: impl Read + Seek, store: &Store, side: Side) -> Result<Pack, Error> {
    let mut zip = ZipArchive::new(file)?;
    if zip.index_for_name(mrpack::INDEX).is_some() {
        return mrpack::read_from(&mut zip, store, side, MAX_UNPACKED);
    }
    if zip.index_for_name(curseforge::MANIFEST).is_some() {
        return curseforge::read_from(&mut zip, store, side, MAX_UNPACKED);
    }
    Err(Error::NoIndex)
}

/// Where in `meta/` what packs say for a side is kept.
fn kind(side: Side) -> &'static str {
    match side {
        Side::Client => "packs",
        Side::Server => "server-packs",
    }
}

/// What all the files a pack has inside it may unpack to together. Packs come
/// from anyone, so nothing in one is trusted to be small.
pub const MAX_UNPACKED: u64 = 8 << 30;
