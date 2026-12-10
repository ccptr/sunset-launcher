// SPDX-License-Identifier: GPL-2.0-or-later
//! What goes into a server's folder of its own: a server's `game/` as it is, or
//! what a lock has, placed afresh.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sunset_store::Store;
use sunset_types::{Lock, PackStatus};

use crate::assemble::{MODS, file_names, folders, free};
use crate::backup::hold;
use crate::worlds::SESSION_LOCK;
use crate::{Claim, Error, check, file};

impl Claim {
    /// Copies `game/` into the folder `to`, which isn't there yet, but for what
    /// is at its top with a name that `leave_out` says, which is given back.
    /// Links are followed. The worlds are held meanwhile, so that no game opens
    /// them; one that is open fails it. `go_on` is asked before each file, and
    /// [`Error::Cancelled`] is the answer to a no. Assemble the instance first,
    /// so that `mods/` is what the lock says.
    pub fn copy_game(
        &self,
        to: &Path,
        leave_out: impl Fn(&OsStr) -> bool,
        go_on: impl Fn() -> bool,
    ) -> Result<Vec<OsString>, Error> {
        self.finish_restore()?;
        let mut held = Vec::new();
        for world in self.worlds()? {
            held.push(hold(&world.name, &world.folder)?);
        }
        let mut copy = Copy { leave_out: &leave_out, go_on: &go_on, left_out: Vec::new() };
        copy.folder(&self.game(), to, true, &mut Vec::new())?;
        Ok(copy.left_out)
    }
}

struct Copy<'a> {
    leave_out: &'a dyn Fn(&OsStr) -> bool,
    go_on: &'a dyn Fn() -> bool,
    left_out: Vec<OsString>,
}

impl Copy<'_> {
    /// `above` are the folders it's in, as they really are.
    fn folder(
        &mut self,
        from: &Path,
        to: &Path,
        top: bool,
        above: &mut Vec<PathBuf>,
    ) -> Result<(), Error> {
        let real = fs::canonicalize(from).map_err(file::error(from))?;
        if above.contains(&real) {
            return Err(file::error(from)(io::Error::other("a link to a folder that it's in")));
        }
        above.push(real);
        fs::create_dir(to).map_err(file::error(to))?;
        let mut names = Vec::new();
        for entry in fs::read_dir(from).map_err(file::error(from))? {
            names.push(entry.map_err(file::error(from))?.file_name());
        }
        names.sort();
        for name in names {
            if top && (self.leave_out)(&name) {
                self.left_out.push(name);
                continue;
            }
            // The game's lock, which reading would let go of, and what a
            // launcher hasn't finished.
            if name == SESSION_LOCK || name.as_encoded_bytes().starts_with(b".sunset-") {
                continue;
            }
            let (from, to) = (from.join(&name), to.join(&name));
            let meta = fs::metadata(&from).map_err(file::error(&from))?;
            if meta.is_dir() {
                self.folder(&from, &to, false, above)?;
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
/// files. Those of the pack's at a path whose first name `leave_out` says are
/// left out, and given back. `go_on` is asked before each file, and
/// [`Error::Cancelled`] is the answer to a no.
pub fn place_lock(
    store: &Store,
    lock: &Lock,
    to: &Path,
    leave_out: impl Fn(&OsStr) -> bool,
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
        if leave_out(OsStr::new(path.split('/').next().unwrap_or(path))) {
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

#[cfg(test)]
mod tests;
