// SPDX-License-Identifier: GPL-2.0-or-later
//! Making `mods/`, `resourcepacks/` and `shaderpacks/` what the lock says, and
//! taking in the jars the user put in `mods/`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufReader, ErrorKind};
use std::path::{Path, PathBuf};

use sunset_store::{Health, JarError, Store, hash_file, read_jar};
use sunset_types::{
    FileHash, FileName, Jar, Lock, LockedContent, LockedMod, ModKey, ModSpec, Spec, Status,
};

use crate::placed::{Placed, PlacedFile};
use crate::{BadFile, Claim, Error, file};

const MODS: &str = "mods";

/// What [`Claim::import`] did.
#[derive(Debug, Default)]
pub struct Import {
    pub added: Vec<ImportedJar>,
    pub skipped: Vec<SkippedJar>,
}

/// A jar that is in the spec now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedJar {
    pub path: PathBuf,
    pub key: ModKey,
    pub mod_id: String,
    /// What the instance already has that is the same mod. It shadows the jar,
    /// unless it's suspended or only there because something depends on it.
    pub already: Option<ModKey>,
    /// The local jar it is in the place of: it was written to where it was
    /// placed, and that changed the store's only copy.
    pub replaces: Option<ModKey>,
}

/// A jar that was left alone.
#[derive(Debug)]
pub struct SkippedJar {
    pub path: PathBuf,
    pub why: WhySkipped,
}

#[derive(Debug, thiserror::Error)]
pub enum WhySkipped {
    #[error("{0}")]
    Unreadable(#[from] JarError),
    #[error("it isn't a mod for a loader this launcher knows")]
    NoMetadata,
    #[error("it is still being written")]
    Changing,
}

/// What [`Claim::assemble`] did to files it hadn't placed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Assembled {
    /// Jars that are in the store, so that they needn't be in `mods/`.
    pub removed: Vec<PathBuf>,
    /// Where files are now that were placed, but aren't mods any more.
    pub set_aside: Vec<PathBuf>,
}

/// An active mod or pack of the lock.
struct Wanted<'a> {
    key: &'a ModKey,
    hash: FileHash,
    name: Option<&'a FileName>,
}

/// A folder in `game/` that the launcher places files in.
struct Folder<'a> {
    name: &'static str,
    extension: &'static str,
    wanted: Vec<Wanted<'a>>,
}

/// What has to be done in a [`Folder`].
#[derive(Default)]
struct Plan {
    folder: PathBuf,
    set_aside: Vec<(PathBuf, PathBuf)>,
    superseded: Vec<PathBuf>,
    /// Placed before, and not wanted any more.
    old: Vec<PathBuf>,
    place: Vec<(FileHash, PathBuf)>,
    /// All that the launcher will have placed there.
    placed: Vec<PlacedFile>,
}

/// What a file in one of the folders is.
enum Found {
    /// As it was placed.
    Ours(FileHash),
    Superseded,
    /// Was placed, but isn't a mod any more.
    Broken,
    Theirs,
}

impl Claim {
    /// Copies jars the user put in `mods/` into the store and adds them to the
    /// spec. They stay where they are until [`assemble`](Self::assemble) finds
    /// that they needn't. Do this before resolving.
    pub fn import(&self, store: &Store) -> Result<Import, Error> {
        let placed = Placed::read(self)?;
        let spec = self.spec()?;
        let lock = self.lock()?;
        let folder = self.game().join(MODS);
        let mut import = Import::default();
        let mut new: Vec<ModSpec> = Vec::new();
        for (name, is_file) in list(&folder)? {
            let path = folder.join(&name);
            if !is_file || !is_jar(&name) {
                continue;
            }
            let rel = relative(MODS, &name);
            if let Some(rel) = &rel
                && placed.unchanged(store, rel, &path)?.is_some()
            {
                continue;
            }
            let hash = hash_file(&path)?;
            let key = ModKey::Local(Box::new(hash));
            let known = spec.mods.iter().chain(&new).any(|m| m.key == key)
                || lock.iter().flat_map(|l| &l.mods).any(|m| m.file == Some(hash));
            if known {
                if store.check(&hash)? != Health::Good {
                    store.import(&path)?;
                }
                continue;
            }
            let meta = match read(&path)? {
                Ok(Jar::Read(meta)) => meta,
                Ok(Jar::NoMetadata | Jar::Unread) => {
                    import.skipped.push(SkippedJar { path, why: WhySkipped::NoMetadata });
                    continue;
                }
                Err(e) => {
                    import.skipped.push(SkippedJar { path, why: e.into() });
                    continue;
                }
            };
            if store.import(&path)? != hash {
                import.skipped.push(SkippedJar { path, why: WhySkipped::Changing });
                continue;
            }
            let file_name = name.to_str().and_then(|n| n.parse().ok());
            let mut replaces = None;
            for old in rel.iter().flat_map(|rel| placed.hashes(rel)) {
                let old_key = ModKey::Local(Box::new(old));
                if spec.mods.iter().any(|m| m.key == old_key)
                    && store.check(&old)? == Health::Damaged
                {
                    replaces = Some(old_key);
                }
            }
            let same = |m: &&LockedMod| m.mod_id.as_ref() == Some(&meta.id);
            let already = match replaces {
                Some(_) => None,
                None => lock.iter().flat_map(|l| &l.mods).find(same).map(|m| m.key.clone()),
            };
            new.push(ModSpec { file_name, ..ModSpec::new(key.clone()) });
            import.added.push(ImportedJar { path, key, mod_id: meta.id, already, replaces });
        }
        if !new.is_empty() {
            self.edit(|spec| {
                for (jar, new) in import.added.iter().zip(new) {
                    match spec.mods.iter_mut().find(|m| Some(&m.key) == jar.replaces.as_ref()) {
                        // With the settings it had.
                        Some(m) => (m.key, m.file_name) = (new.key, new.file_name),
                        None => spec.mods.push(new),
                    }
                }
            })?;
        }
        Ok(import)
    }

    /// Makes `mods/`, `resourcepacks/` and `shaderpacks/` what the lock says. Do
    /// this before launching, and not while the game runs.
    pub fn assemble(&self, store: &Store) -> Result<Assembled, Error> {
        let spec = self.spec()?;
        let lock = self.lock()?;
        let folders = folders(lock.as_ref())?;
        check(store, &folders)?;
        let placed = Placed::read(self)?;
        let mut plans = Vec::new();
        for folder in &folders {
            let path = self.game().join(folder.name);
            file::clean(&path);
            plans.push(plan(store, folder, path, &placed, &spec, lock.as_ref())?);
        }
        let new = Placed::new(plans.iter().flat_map(|p| p.placed.iter().cloned()));
        let both = placed.and(&new);
        if both != placed {
            both.write(self)?;
        }
        let mut done = Assembled::default();
        for plan in plans {
            carry_out(store, plan, &mut done)?;
        }
        if new != both {
            new.write(self)?;
        }
        Ok(done)
    }
}

/// The folders, and what the lock wants in them.
fn folders(lock: Option<&Lock>) -> Result<[Folder<'_>; 3], Error> {
    let mods = lock.map_or(&[][..], |l| &l.mods);
    let mods = mods.iter().map(|m| (m.status, &m.key, m.file, &m.file_name));
    let packs = |list: fn(&Lock) -> &[LockedContent]| {
        let list = lock.map_or(&[][..], list);
        list.iter().map(|p| (p.status, &p.key, p.file, &p.file_name))
    };
    Ok([
        Folder { name: MODS, extension: "jar", wanted: active(mods)? },
        Folder {
            name: "resourcepacks",
            extension: "zip",
            wanted: active(packs(|l| &l.resource_packs))?,
        },
        Folder {
            name: "shaderpacks",
            extension: "zip",
            wanted: active(packs(|l| &l.shader_packs))?,
        },
    ])
}

type Entry<'a> = (Status, &'a ModKey, Option<FileHash>, &'a Option<FileName>);

fn active<'a>(entries: impl Iterator<Item = Entry<'a>>) -> Result<Vec<Wanted<'a>>, Error> {
    let active = entries.filter(|(status, ..)| *status == Status::Active);
    let wanted = active.map(|(_, key, hash, name)| {
        let hash = hash.ok_or_else(|| Error::NoFile(key.clone()))?;
        Ok(Wanted { key, hash, name: name.as_ref() })
    });
    wanted.collect()
}

/// All of them, so that everything that has to be downloaded again is known at
/// once.
fn check(store: &Store, folders: &[Folder]) -> Result<(), Error> {
    let mut bad = Vec::new();
    for wanted in folders.iter().flat_map(|f| &f.wanted) {
        match store.check(&wanted.hash)? {
            Health::Good => {}
            health => bad.push(BadFile { key: wanted.key.clone(), hash: wanted.hash, health }),
        }
    }
    match bad.is_empty() {
        true => Ok(()),
        false => Err(Error::BadFiles(bad)),
    }
}

fn plan(
    store: &Store,
    folder: &Folder,
    path: PathBuf,
    placed: &Placed,
    spec: &Spec,
    lock: Option<&Lock>,
) -> Result<Plan, Error> {
    let mut plan = Plan::default();
    let mut ours = Vec::new();
    let mut broken = Vec::new();
    // In lowercase, as some file systems don't tell the cases apart.
    let mut taken = HashSet::new();
    for (name, is_file) in list(&path)? {
        let at = path.join(&name);
        let found = match is_file {
            true => classify(store, folder, &name, &at, placed, spec, lock)?,
            false => Found::Theirs,
        };
        match found {
            Found::Ours(hash) => ours.push((name, hash)),
            Found::Superseded => plan.superseded.push(at),
            Found::Broken => broken.push((name, at)),
            Found::Theirs => drop(taken.insert(name.to_string_lossy().to_lowercase())),
        }
    }
    for (name, at) in broken {
        let to = free(
            &taken,
            (1..).map(|n| match n {
                1 => format!("{}.changed", name.to_string_lossy()),
                n => format!("{}.changed-{n}", name.to_string_lossy()),
            }),
        );
        taken.insert(to.to_lowercase());
        plan.set_aside.push((at, path.join(to)));
    }
    let mut hashes = HashSet::new();
    let mut names = HashSet::new();
    for wanted in folder.wanted.iter().filter(|w| hashes.insert(w.hash)) {
        let name = free(&taken, file_names(wanted, folder.extension));
        taken.insert(name.to_lowercase());
        if !ours.iter().any(|(n, hash)| *n == *name && *hash == wanted.hash) {
            plan.place.push((wanted.hash, path.join(&name)));
        }
        plan.placed.push(PlacedFile { path: format!("{}/{name}", folder.name), hash: wanted.hash });
        names.insert((OsString::from(name), wanted.hash));
    }
    let old = ours.into_iter().filter(|file| !names.contains(file));
    plan.old = old.map(|(name, _)| path.join(name)).collect();
    plan.folder = path;
    Ok(plan)
}

fn classify(
    store: &Store,
    folder: &Folder,
    name: &OsString,
    at: &Path,
    placed: &Placed,
    spec: &Spec,
    lock: Option<&Lock>,
) -> Result<Found, Error> {
    let rel = relative(folder.name, name);
    if let Some(rel) = &rel
        && let Some(hash) = placed.unchanged(store, rel, at)?
    {
        return Ok(Found::Ours(hash));
    }
    if folder.name != MODS || !is_jar(name) {
        return Ok(Found::Theirs);
    }
    let hash = hash_file(at)?;
    let stored = store.check(&hash)? == Health::Good;
    let mods = lock.map_or(&[][..], |l| &l.mods);
    if stored && mods.iter().any(|m| m.file == Some(hash)) {
        return Ok(Found::Superseded);
    }
    Ok(match read(at)? {
        Ok(Jar::Read(meta)) => {
            let local = |m: &ModSpec| matches!(&m.key, ModKey::Local(h) if **h == hash);
            let active =
                |m: &LockedMod| m.status == Status::Active && m.mod_id.as_ref() == Some(&meta.id);
            // Both would be loaded otherwise.
            match stored && spec.mods.iter().any(local) && mods.iter().any(active) {
                true => Found::Superseded,
                false => Found::Theirs,
            }
        }
        // Or a damaged file would stay for good, next to the one it was.
        _ if rel.is_some_and(|rel| placed.hashes(&rel).next().is_some()) => Found::Broken,
        _ => Found::Theirs,
    })
}

fn carry_out(store: &Store, plan: Plan, done: &mut Assembled) -> Result<(), Error> {
    for (from, to) in plan.set_aside {
        file::rename(&from, &to)?;
        done.set_aside.push(to);
    }
    for path in plan.superseded {
        file::delete(&path)?;
        done.removed.push(path);
    }
    // First, as a new name may only differ in case.
    for path in plan.old {
        file::delete(&path)?;
    }
    if !plan.place.is_empty() {
        fs::create_dir_all(&plan.folder).map_err(file::error(&plan.folder))?;
    }
    for (hash, to) in plan.place {
        file::place(store, &hash, &to)?;
    }
    // Before `instance.placed` forgets the old ones. Also if a crash is why
    // there was nothing to do.
    match plan.folder.is_dir() {
        true => file::sync(&plan.folder),
        false => Ok(()),
    }
}

/// What a file may be called, best first.
fn file_names(wanted: &Wanted, extension: &str) -> impl Iterator<Item = String> {
    let hex = wanted.hash.to_hex();
    let name = match wanted.name {
        Some(name) => name.to_string(),
        None => format!("{}.{extension}", &hex[..16]),
    };
    (0..).map(move |n| {
        let (stem, extension) = name.rsplit_once('.').unwrap_or((&name, ""));
        let dot = if extension.is_empty() { "" } else { "." };
        // File systems allow 255 bytes.
        let stem = &stem[..stem.floor_char_boundary(200)];
        match n {
            0 => name.clone(),
            1 => format!("{stem}-{}{dot}{extension}", &hex[..8]),
            n => format!("{stem}-{}-{n}{dot}{extension}", &hex[..8]),
        }
    })
}

fn free(taken: &HashSet<String>, mut names: impl Iterator<Item = String>) -> String {
    names.find(|n| !taken.contains(&n.to_lowercase())).expect("the names don't end")
}

/// The names of what is in a folder, sorted, and whether each is a file. A link
/// isn't. Empty if there is no such folder.
fn list(folder: &Path) -> Result<Vec<(OsString, bool)>, Error> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(file::error(folder)(e)),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.map_err(file::error(folder))?;
        let kind = entry.file_type().map_err(file::error(&entry.path()))?;
        found.push((entry.file_name(), kind.is_file()));
    }
    found.sort();
    Ok(found)
}

/// Whether Fabric Loader would load it.
fn is_jar(name: &OsString) -> bool {
    let name = name.to_string_lossy();
    name.ends_with(".jar") && !name.starts_with('.')
}

/// As in `instance.placed`.
fn relative(folder: &str, name: &OsString) -> Option<String> {
    Some(format!("{folder}/{}", name.to_str()?))
}

fn read(path: &Path) -> Result<Result<Jar, JarError>, Error> {
    let jar = File::open(path).map_err(file::error(path))?;
    Ok(read_jar(BufReader::new(jar)))
}

#[cfg(test)]
mod tests;
