// SPDX-License-Identifier: GPL-2.0-or-later
//! The files a pack has outside `mods/`, which are changed as part of a commit.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sunset_store::{Store, hash_file};
use sunset_types::{FileHash, Lock, ModKey, PackFile, PackPath, Side, overlap};

use crate::{Error, check, file};

/// A file that isn't what the pack says, and was left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub path: PathBuf,
    pub why: WhyKept,
    /// Where the pack's is instead, if it still has one and there was a place
    /// for it.
    pub pack_new: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WhyKept {
    #[error("it was edited, or isn't from the pack")]
    Edited,
    #[error("it isn't a file that can be read")]
    NotAFile,
    #[error("its folder is a file, or a link out of the instance")]
    Unreachable,
}

/// What a commit does to the pack's files. It's written down, as what is there
/// when it's carried out may not be what was there before a crash.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Changes {
    #[serde(default, rename = "file", skip_serializing_if = "Vec::is_empty")]
    files: Vec<FileChange>,
    /// New ones, which are never changed again.
    #[serde(default, rename = "world", skip_serializing_if = "Vec::is_empty")]
    worlds: Vec<World>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FileChange {
    path: PackPath,
    /// What it is if the user hasn't edited it. Absent if it wasn't the pack's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old: Option<FileHash>,
    /// Absent if it isn't the pack's any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new: Option<FileHash>,
}

#[derive(Debug, Serialize, Deserialize)]
struct World {
    path: PackPath,
    #[serde(rename = "file")]
    files: Vec<PackFile>,
}

impl Changes {
    /// What has to change for `new` to be installed where `old` is, on `side`.
    /// A rollback doesn't touch worlds.
    pub fn new(
        game: &Path,
        side: Side,
        old: Option<&Lock>,
        new: &Lock,
        with_worlds: bool,
    ) -> Result<Self, Error> {
        let (old, new) = (files(old), files(Some(new)));
        refuse_overlaps(new)?;
        let game = Game::open(game)?;
        let in_worlds = InWorlds::new(side, old.iter().chain(new));
        let by_path = |files: &[PackFile]| -> BTreeMap<PackPath, FileHash> {
            let files = files.iter().filter(|f| in_worlds.world(&f.path).is_none());
            files.map(|f| (f.path.clone(), f.hash)).collect()
        };
        let (olds, news) = (by_path(old), by_path(new));
        let paths: BTreeSet<_> = olds.keys().chain(news.keys()).collect();
        let files = paths.into_iter().map(|path| FileChange {
            path: path.clone(),
            old: olds.get(path).copied(),
            new: news.get(path).copied(),
        });
        let mut changes =
            Self { files: files.filter(|f| f.old != f.new).collect(), worlds: Vec::new() };
        if with_worlds {
            let olds = in_worlds.worlds(old);
            for (path, files) in in_worlds.worlds(new) {
                // One that the user deleted only comes back if it's a new one.
                let is_new = olds.get(&path) != Some(&files);
                if is_new && matches!(game.at(path.as_str())?, At::Nothing | At::Unreachable) {
                    changes.worlds.push(World { path, files });
                }
            }
        }
        Ok(changes)
    }

    /// Fails if a file that is needed is missing from the store or damaged.
    pub fn check(&self, store: &Store, pack: Option<&ModKey>) -> Result<(), Error> {
        let files = self.files.iter().filter_map(|f| f.new);
        let worlds = self.worlds.iter().flat_map(|w| &w.files).map(|f| f.hash);
        let hashes: BTreeSet<_> = files.chain(worlds).collect();
        // Only a pack has files.
        let wanted = pack.into_iter().flat_map(|key| hashes.iter().map(move |hash| (key, *hash)));
        check(store, wanted)
    }

    /// Makes the changes, some or all of which may have been made before.
    /// [`check`](Self::check) them first.
    pub fn carry_out(&self, store: &Store, game: &Path) -> Result<Vec<Kept>, Error> {
        if self.files.is_empty() && self.worlds.is_empty() {
            return Ok(Vec::new());
        }
        let mut run = Run {
            store,
            game: Game::open(game)?,
            kept: Vec::new(),
            cleaned: HashSet::new(),
            changed: BTreeSet::new(),
        };
        // First, as a new path may only differ in case, or be a folder's that
        // is empty then.
        for change in &self.files {
            if let (Some(old), None) = (change.old, change.new) {
                run.remove(&change.path, old, &self.files)?;
            }
        }
        for change in &self.files {
            if let Some(new) = change.new {
                run.place(&change.path, change.old, new)?;
            }
        }
        for world in &self.worlds {
            run.place_world(world)?;
        }
        // Before the journal goes away. Also if a crash is why there was nothing
        // to do.
        for folder in run.changed.iter().filter(|f| f.is_dir()) {
            file::sync(folder)?;
        }
        Ok(run.kept)
    }
}

/// Whether the launcher put this file there as the pack's.
pub fn has(lock: Option<&Lock>, path: &str, hash: &FileHash) -> bool {
    files(lock).iter().any(|f| f.path.as_str() == path && f.hash == *hash)
}

fn files(lock: Option<&Lock>) -> &[PackFile] {
    lock.and_then(|l| l.pack.as_ref()).map_or(&[], |p| &p.files)
}

/// Which of a pack's files are in a world: on a client those in `saves/`; on a
/// server those in a folder at the top with a `level.dat` in it, as a server's
/// world can be called anything.
enum InWorlds {
    Saves,
    /// The folders, from both locks, so that a file is in a world in both or in
    /// neither.
    Folders(HashSet<String>),
}

impl InWorlds {
    fn new<'a>(side: Side, files: impl Iterator<Item = &'a PackFile>) -> Self {
        match side {
            Side::Client => Self::Saves,
            Side::Server => Self::Folders(
                files
                    .filter_map(|f| f.path.as_str().strip_suffix("/level.dat"))
                    .filter(|folder| !folder.contains('/'))
                    .map(str::to_owned)
                    .collect(),
            ),
        }
    }

    /// The world a file is in: the path of its folder.
    fn world(&self, path: &PackPath) -> Option<PackPath> {
        match self {
            Self::Saves => path.world(),
            Self::Folders(folders) => {
                let (first, _) = path.as_str().split_once('/')?;
                folders.contains(first).then(|| first.parse().ok()).flatten()
            }
        }
    }

    fn worlds(&self, files: &[PackFile]) -> BTreeMap<PackPath, Vec<PackFile>> {
        let mut worlds = BTreeMap::<_, Vec<_>>::new();
        for file in files {
            if let Some(world) = self.world(&file.path) {
                worlds.entry(world).or_default().push(file.clone());
            }
        }
        for files in worlds.values_mut() {
            files.sort_by(|a, b| a.path.cmp(&b.path));
        }
        worlds
    }
}

/// Not everything can be installed if two files have the same path, or one is
/// where another has a folder.
fn refuse_overlaps(files: &[PackFile]) -> Result<(), Error> {
    match overlap(files.iter().map(|f| &f.path)) {
        Some((a, b)) => Err(Error::Overlap(a.clone(), b.clone())),
        None => Ok(()),
    }
}

/// What there is at a path.
enum At {
    Nothing,
    File(FileHash),
    /// A folder, a link, or a file that can't be read.
    Other,
    /// Its folder is a file, or leads out of `game/`.
    Unreachable,
}

/// The game directory, as its real path.
struct Game(PathBuf);

impl Game {
    fn open(game: &Path) -> Result<Self, Error> {
        fs::create_dir_all(game).map_err(file::error(game))?;
        Ok(Self(fs::canonicalize(game).map_err(file::error(game))?))
    }

    fn path(&self, path: &str) -> PathBuf {
        let mut full = self.0.clone();
        full.extend(path.split('/'));
        full
    }

    fn at(&self, path: &str) -> Result<At, Error> {
        let mut full = self.0.clone();
        let mut names = path.split('/').peekable();
        while let Some(name) = names.next() {
            full.push(name);
            let meta = match fs::symlink_metadata(&full) {
                Ok(meta) => meta,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(At::Nothing),
                Err(e) => return Err(file::error(&full)(e)),
            };
            if names.peek().is_none() {
                return match meta.is_file() {
                    true => read(&full),
                    false => Ok(At::Other),
                };
            }
            // A link may lead somewhere else in here.
            let inside = || fs::canonicalize(&full).is_ok_and(|p| p.starts_with(&self.0));
            if !(meta.is_dir() || (full.is_dir() && inside())) {
                return Ok(At::Unreachable);
            }
        }
        Ok(At::Nothing)
    }
}

fn read(path: &Path) -> Result<At, Error> {
    match hash_file(path) {
        Ok(hash) => Ok(At::File(hash)),
        Err(sunset_store::Error::File { source, .. })
            if source.kind() == ErrorKind::PermissionDenied =>
        {
            Ok(At::Other)
        }
        Err(e) => Err(e.into()),
    }
}

/// Changes being carried out.
struct Run<'a> {
    store: &'a Store,
    game: Game,
    kept: Vec<Kept>,
    /// The folders that what a crash left in them was removed from.
    cleaned: HashSet<PathBuf>,
    /// The folders that have to be synced.
    changed: BTreeSet<PathBuf>,
}

impl Run<'_> {
    fn remove(&mut self, path: &PackPath, old: FileHash, all: &[FileChange]) -> Result<(), Error> {
        let full = self.game.path(path.as_str());
        match self.game.at(path.as_str())? {
            At::Nothing => {}
            At::File(hash) if hash == old => drop(file::delete(&full)?),
            // It was removed before a crash.
            at if self.is_replaced(path, &at, all)? => {}
            at => {
                self.keep(full, why(&at), None);
                return Ok(());
            }
        }
        // The folders that were there for it.
        for folder in full.ancestors().skip(1).take_while(|f| *f != self.game.0) {
            if folder.is_dir() && !file::remove_empty(folder)? {
                break;
            }
        }
        self.touched(&full);
        Ok(())
    }

    /// Whether what is at a path that was the pack's is another of its files now:
    /// one whose path only differs in case, or that is where its folder was.
    fn is_replaced(&self, path: &PackPath, at: &At, all: &[FileChange]) -> Result<bool, Error> {
        let path = path.folded();
        for change in all {
            let Some(new) = change.new else { continue };
            let is_it = match at {
                At::File(hash) => change.path.folded() == path && *hash == new,
                At::Unreachable => {
                    let rest = path.strip_prefix(&change.path.folded());
                    rest.is_some_and(|rest| rest.starts_with('/'))
                        && matches!(self.game.at(change.path.as_str())?, At::File(h) if h == new)
                }
                At::Nothing | At::Other => false,
            };
            if is_it {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn place(
        &mut self,
        path: &PackPath,
        old: Option<FileHash>,
        new: FileHash,
    ) -> Result<(), Error> {
        let full = self.game.path(path.as_str());
        let at = self.game.at(path.as_str())?;
        if matches!(at, At::Unreachable) {
            self.keep(full, WhyKept::Unreachable, None);
            return Ok(());
        }
        self.clean_around(&full);
        self.touched(&full);
        match at {
            At::File(hash) if hash == new => Ok(()),
            At::File(hash) if Some(hash) != old => self.place_beside(path, full, &at, new),
            At::Other => self.place_beside(path, full, &at, new),
            _ => file::install(self.store, &new, &full),
        }
    }

    fn place_beside(
        &mut self,
        path: &PackPath,
        full: PathBuf,
        at: &At,
        new: FileHash,
    ) -> Result<(), Error> {
        let beside = format!("{path}.pack-new");
        let to = self.game.path(&beside);
        let pack_new = match self.game.at(&beside)? {
            At::File(hash) if hash == new => Some(to),
            At::File(_) | At::Nothing => {
                file::install(self.store, &new, &to)?;
                Some(to)
            }
            At::Other | At::Unreachable => None,
        };
        self.keep(full, why(at), pack_new);
        Ok(())
    }

    /// Whole, as otherwise what isn't there yet could end up in one the user put
    /// there after a crash.
    fn place_world(&mut self, world: &World) -> Result<(), Error> {
        let full = self.game.path(world.path.as_str());
        match self.game.at(world.path.as_str())? {
            At::Nothing => {}
            At::Unreachable => {
                self.keep(full, WhyKept::Unreachable, None);
                return Ok(());
            }
            At::File(_) | At::Other => {
                self.touched(&full);
                return Ok(());
            }
        }
        self.clean_around(&full);
        let saves = full.parent().unwrap_or(&self.game.0);
        let part = file::part_path(saves);
        let mut folders = BTreeSet::new();
        for file in &world.files {
            let rest = &file.path.as_str()[world.path.as_str().len()..];
            let mut to = part.clone();
            to.extend(rest.split('/').filter(|name| !name.is_empty()));
            file::install(self.store, &file.hash, &to)?;
            folders.extend(to.ancestors().skip(1).take_while(|f| *f != saves).map(Path::to_owned));
        }
        // Before it gets its name, like a file.
        for folder in &folders {
            file::sync(folder)?;
        }
        file::rename(&part, &full)?;
        self.touched(&full);
        Ok(())
    }

    fn clean_around(&mut self, path: &Path) {
        if let Some(folder) = path.parent()
            && self.cleaned.insert(folder.to_owned())
        {
            file::clean(folder);
        }
    }

    /// Its folder may be new, and that one's too.
    fn touched(&mut self, path: &Path) {
        let folders = path.ancestors().skip(1).take_while(|f| f.starts_with(&self.game.0));
        self.changed.extend(folders.map(Path::to_owned));
    }

    fn keep(&mut self, path: PathBuf, why: WhyKept, pack_new: Option<PathBuf>) {
        self.kept.push(Kept { path, why, pack_new });
    }
}

fn why(at: &At) -> WhyKept {
    match at {
        At::Other => WhyKept::NotAFile,
        At::Unreachable => WhyKept::Unreachable,
        At::Nothing | At::File(_) => WhyKept::Edited,
    }
}

#[cfg(test)]
mod tests;
