// SPDX-License-Identifier: GPL-2.0-or-later
//! What goes into a server's folder of its own: a server's `game/` as it is, or
//! what a lock has, placed afresh.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sunset_store::{Store, hash_file};
use sunset_types::{FileHash, Lock, PackStatus, Spec};

use crate::assemble::{MODS, file_names, folders, free};
use crate::backup::hold;
use crate::placed::{Placed, PlacedFile};
use crate::worlds::SESSION_LOCK;
use crate::{Claim, Error, Instance, InstanceId, check, edit, file};

impl Claim {
    /// Copies `game/` into the folder `to`, which isn't there yet, but for what
    /// is at a path (from `game/`, with `/`) that `leave_out` says, which is
    /// given back. Links are followed. The worlds are held meanwhile, so that no
    /// game opens them; one that is open fails it. `go_on` is asked before each
    /// file, and [`Error::Cancelled`] is the answer to a no. Assemble the
    /// instance first, so that `mods/` is what the lock says.
    pub fn copy_game(
        &self,
        to: &Path,
        leave_out: impl Fn(&str) -> bool,
        go_on: impl Fn() -> bool,
    ) -> Result<Vec<String>, Error> {
        self.finish_restore()?;
        let mut held = Vec::new();
        for world in self.worlds()? {
            held.push(hold(&world.name, &world.folder)?);
        }
        fs::create_dir(to).map_err(file::error(to))?;
        let mut copy = Copy { leave_out: &leave_out, go_on: &go_on, left_out: Vec::new() };
        copy.folder(&self.game(), to, "", &mut Vec::new())?;
        Ok(copy.left_out)
    }

    /// Copies the folder `name` of `game/`, such as `config`, to the same place
    /// in `to`, over what is there, as [`copy_game`](Self::copy_game) copies
    /// all of it. Nothing if there is no such folder.
    pub fn copy_folder(
        &self,
        name: &str,
        to: &Path,
        leave_out: impl Fn(&str) -> bool,
        go_on: impl Fn() -> bool,
    ) -> Result<Vec<String>, Error> {
        let from = self.game().join(name);
        if !from.is_dir() {
            return Ok(Vec::new());
        }
        let mut copy = Copy { leave_out: &leave_out, go_on: &go_on, left_out: Vec::new() };
        if leave_out(name) {
            return Ok(vec![name.to_owned()]);
        }
        copy.folder(&from, &to.join(name), name, &mut Vec::new())?;
        Ok(copy.left_out)
    }
}

struct Copy<'a> {
    leave_out: &'a dyn Fn(&str) -> bool,
    go_on: &'a dyn Fn() -> bool,
    left_out: Vec<String>,
}

impl Copy<'_> {
    /// `path` is where `from` is in `game/`, and `above` are the folders it's
    /// in, as they really are.
    fn folder(
        &mut self,
        from: &Path,
        to: &Path,
        path: &str,
        above: &mut Vec<PathBuf>,
    ) -> Result<(), Error> {
        let real = fs::canonicalize(from).map_err(file::error(from))?;
        if above.contains(&real) {
            return Err(file::error(from)(io::Error::other("a link to a folder that it's in")));
        }
        above.push(real);
        fs::create_dir_all(to).map_err(file::error(to))?;
        let mut names = Vec::new();
        for entry in fs::read_dir(from).map_err(file::error(from))? {
            names.push(entry.map_err(file::error(from))?.file_name());
        }
        names.sort();
        for name in names {
            // The game's lock, which reading would let go of, and what a
            // launcher hasn't finished.
            if name == SESSION_LOCK || name.as_encoded_bytes().starts_with(b".sunset-") {
                continue;
            }
            let inside = match path {
                "" => name.to_string_lossy().into_owned(),
                path => format!("{path}/{}", name.to_string_lossy()),
            };
            if (self.leave_out)(&inside) {
                self.left_out.push(inside);
                continue;
            }
            let (from, to) = (from.join(&name), to.join(&name));
            let meta = fs::metadata(&from).map_err(file::error(&from))?;
            if meta.is_dir() {
                self.folder(&from, &to, &inside, above)?;
            } else if meta.is_file() {
                if !(self.go_on)() {
                    return Err(Error::Cancelled);
                }
                // A reflink where the file system has them.
                fs::copy(&from, &to).map_err(file::error(&from))?;
            } else {
                return Err(file::error(&from)(io::Error::other("neither a file nor a folder")));
            }
        }
        above.pop();
        Ok(())
    }
}

/// Puts into the folder `to`, which has nothing in it yet, what `lock` has
/// active: its mods in `mods/`, named as assembling names them, and its pack's
/// files. Those of the pack's at a path that `leave_out` says are left out, and
/// given back. `go_on` is asked before each file, and
/// [`Error::Cancelled`] is the answer to a no.
pub fn place_lock(
    store: &Store,
    lock: &Lock,
    to: &Path,
    leave_out: impl Fn(&str) -> bool,
    go_on: impl Fn() -> bool,
) -> Result<Vec<String>, Error> {
    let [mods, ..] = folders(Some(lock))?;
    let pack = lock.pack.as_ref().filter(|p| p.status == PackStatus::Active);
    let pack_files = pack.map(|p| (&p.key, p.files.as_slice()));
    let pack_files =
        pack_files.into_iter().flat_map(|(key, files)| files.iter().map(move |f| (key, f)));
    let wanted = mods.wanted.iter().map(|w| (w.key, w.hash));
    check(store, wanted.chain(pack_files.clone().map(|(key, f)| (key, f.hash))))?;

    let mut taken = HashSet::new();
    let mut hashes = HashSet::new();
    let folder = to.join(MODS);
    for wanted in mods.wanted.iter().filter(|w| hashes.insert(w.hash)) {
        let name = free(&taken, file_names(wanted, mods.extension));
        taken.insert(name.to_lowercase());
        if !go_on() {
            return Err(Error::Cancelled);
        }
        file::place(store, &wanted.hash, &folder.join(name))?;
    }
    let mut left_out = Vec::new();
    for (_, f) in pack_files {
        let path = f.path.as_str();
        if leave_out(path) {
            left_out.push(path.to_owned());
            continue;
        }
        if !go_on() {
            return Err(Error::Cancelled);
        }
        let mut full = to.to_owned();
        full.extend(path.split('/'));
        file::place(store, &f.hash, &full)?;
    }
    Ok(left_out)
}

/// Makes the folder `to`, which has a server's files in it, a portable
/// instance of `spec`: writes [`OURS`](crate::OURS) into it, with `instance.toml`. With a
/// `lock`, it's installed as that says, and what of the lock's is in `mods/`
/// (or the other folders that assembling fills) counts as placed by the
/// launcher, so that it's neither imported nor placed again. Without one, it's
/// installed when it's first updated or launched. `like` is an instance whose
/// `instance.toml` it's written as, comments and all, where it reads the same.
pub fn make_portable(
    to: &Path,
    spec: &Spec,
    like: Option<&Instance>,
    lock: Option<&Lock>,
) -> Result<(), Error> {
    let text = match like {
        Some(like) => {
            let path = like.spec_path();
            let text = file::read(&path)?.ok_or_else(|| Error::Missing(like.id.clone()))?;
            edit::edit(&text, &file::parse(&path, &text)?, spec)?
        }
        None => edit::render(spec)?,
    };
    let id = InstanceId::portable(to).map_err(file::error(to))?;
    let instance = Instance::portable(id, to);
    fs::create_dir_all(&instance.own).map_err(file::error(&instance.own))?;
    file::write(&instance.spec_path(), &text)?;
    let Some(lock) = lock else { return Ok(()) };
    file::write(&instance.lock_path(), &toml::to_string(lock)?)?;
    let mut placed = Vec::new();
    for folder in folders(Some(lock))? {
        let wanted: HashSet<FileHash> = folder.wanted.iter().map(|w| w.hash).collect();
        let path = to.join(folder.name);
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(file::error(&path)(e)),
        };
        for entry in entries {
            let entry = entry.map_err(file::error(&path))?;
            let at = entry.path();
            let (Some(name), true) = (entry.file_name().to_str().map(str::to_owned), at.is_file())
            else {
                continue;
            };
            let hash = hash_file(&at)?;
            if wanted.contains(&hash) {
                // Read once more when it's first assembled, as it has no stamp.
                placed.push(PlacedFile {
                    path: format!("{}/{name}", folder.name),
                    hash,
                    stamp: None,
                });
            }
        }
    }
    Placed::new(placed).write(&instance)
}

#[cfg(test)]
mod tests;
