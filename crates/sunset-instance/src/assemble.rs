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
    FileHash, FileName, Group, Jar, JarMeta, Lock, LockedContent, LockedMod, ModKey, ModSpec, Spec,
    Status,
};

use crate::placed::{Placed, PlacedFile};
use crate::{Claim, Error, check, file, pack};

pub(crate) const MODS: &str = "mods";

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
    /// The local mod it is in the place of, as it was that one's jar that changed.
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
    /// It's the jar the launcher placed there, but no longer as it was, so it's
    /// set aside and placed again when the instance is next assembled.
    #[error("it's the jar the launcher placed there, damaged")]
    Damaged,
}

/// What [`Claim::assemble`] did to files it hadn't placed, and where it placed
/// files that weren't there as they should be.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Assembled {
    /// Jars that are in the store, so that they needn't be in `mods/`.
    pub removed: Vec<PathBuf>,
    /// Where files are now that were placed, but aren't mods any more.
    pub set_aside: Vec<PathBuf>,
    /// Files placed: new ones, and again those that were missing or damaged.
    pub placed: Vec<PathBuf>,
}

/// How [`Claim::assemble_with`] goes about it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Assembly {
    /// Every file it placed is read, whatever its stamp says.
    pub read_all: bool,
    /// Nothing is changed, and the store isn't checked: what would be done is
    /// given back. Where a file would be set aside, it's given as it is now.
    pub dry_run: bool,
}

/// An active mod or pack of the lock.
pub(crate) struct Wanted<'a> {
    pub key: &'a ModKey,
    pub hash: FileHash,
    pub name: Option<&'a FileName>,
}

/// A folder in `game/` that the launcher places files in.
pub(crate) struct Folder<'a> {
    pub name: &'static str,
    pub extension: &'static str,
    pub wanted: Vec<Wanted<'a>>,
}

/// What has to be done in a [`Folder`].
#[derive(Default)]
struct Plan {
    folder: PathBuf,
    set_aside: Vec<(PathBuf, PathBuf)>,
    superseded: Vec<PathBuf>,
    /// Placed before, and not wanted any more.
    old: Vec<(PathBuf, FileHash)>,
    place: Vec<(FileHash, PathBuf)>,
    /// All that the launcher will have placed there.
    placed: Vec<PlacedFile>,
}

impl Plan {
    /// Whether what is to be removed is what the launcher placed, by its contents.
    fn old_are_ours(&self) -> Result<bool, Error> {
        for (path, hash) in &self.old {
            if hash_file(path)? != *hash {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// What a file in one of the folders is.
enum Found {
    /// As it was placed.
    Ours(PlacedFile),
    Superseded,
    /// What a local jar that was placed there, with this hash, was changed to. The
    /// lock doesn't have it yet.
    Newer(FileHash),
    /// Was placed, but isn't a mod any more.
    Broken,
    Theirs,
}

/// A jar that isn't as it was placed, if it was.
struct Changed<'a> {
    mod_id: &'a str,
    /// Where it is, as in `instance.placed`.
    rel: Option<&'a str>,
    in_spec: bool,
}

impl Changed<'_> {
    /// The local mod of the spec that this is the new jar of, if it's the same
    /// mod as the one that was there. None of `taken`, which have a new jar.
    fn replaces(
        &self,
        store: &Store,
        placed: &Placed,
        spec: &Spec,
        lock: Option<&Lock>,
        name: &Option<FileName>,
        taken: &[&ModKey],
    ) -> Option<ModKey> {
        let locked = |key: &ModKey| lock?.mods.iter().find(|m| m.key == *key);
        let same_mod = |key: &ModKey| match key {
            ModKey::Local(hash) => match locked(key).and_then(|m| m.mod_id.as_deref()) {
                Some(id) => id == self.mod_id,
                None => store
                    .jar(hash)
                    .is_ok_and(|jar| jar.meta().is_some_and(|meta| meta.id == self.mod_id)),
            },
            _ => false,
        };
        let others = || spec.mods.iter().filter(|m| !taken.contains(&&m.key));
        let there: Vec<_> = self.rel.into_iter().flat_map(|rel| placed.hashes(rel)).collect();
        let found = if there.is_empty() {
            // It was changed before it was ever placed.
            others().find(|m| {
                !self.in_spec
                    && m.enabled
                    && name.is_some()
                    && m.file_name == *name
                    && same_mod(&m.key)
            })
        } else {
            let was = there.into_iter().map(|hash| ModKey::Local(Box::new(hash)));
            let known =
                |key: &ModKey| locked(key).is_some() || spec.mods.iter().any(|m| m.key == *key);
            let was: Vec<_> = was.filter(|key| known(key) && same_mod(key)).collect();
            let was_placed = others().find(|m| was.contains(&m.key));
            // Or it was changed once more, before the lock had what it was then.
            let again = !self.in_spec && !was.is_empty();
            was_placed.or_else(|| {
                let same = others().filter(|m| again && same_mod(&m.key));
                same.min_by_key(|m| !m.enabled)
            })
        };
        found.map(|m| m.key.clone())
    }
}

/// Whether a jar of the mod `meta` at `rel` (in `game/`), which isn't as it
/// was placed, is the jar the launcher placed there for a mod from a platform,
/// damaged: the same mod at the same version. A mod that updates itself by
/// replacing its jar has another version, and is imported. If what was placed
/// can't be read, as on a computer whose store hasn't got it, the same mod is
/// taken to be damaged.
fn damaged(
    store: &Store,
    placed: &Placed,
    rel: Option<&str>,
    lock: Option<&Lock>,
    meta: &JarMeta,
) -> Result<bool, Error> {
    let Some(rel) = rel else { return Ok(false) };
    let mods = lock.map_or(&[][..], |l| &l.mods);
    for hash in placed.hashes(rel) {
        let tracked = |m: &LockedMod| {
            m.file == Some(hash)
                && !matches!(m.key, ModKey::Local(_))
                && m.mod_id.as_deref() == Some(meta.id.as_str())
        };
        if !mods.iter().any(tracked) {
            continue;
        }
        let same = match store.jar(&hash) {
            Ok(jar) => jar.meta().is_none_or(|was| was.version == meta.version),
            Err(_) => true,
        };
        if same {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the spec has another jar now than this local mod's, or none.
fn is_gone(m: &LockedMod, spec: &Spec) -> bool {
    let local = m.group == Group::User && matches!(m.key, ModKey::Local(_));
    local && spec.mods.iter().all(|s| s.key != m.key)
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
                && placed.unchanged(rel, &path)?.is_some()
            {
                continue;
            }
            let hash = hash_file(&path)?;
            let key = ModKey::Local(Box::new(hash));
            let in_spec = spec.mods.iter().chain(&new).any(|m| m.key == key);
            let in_lock = lock.iter().flat_map(|l| &l.mods).any(|m| m.file == Some(hash));
            let stored = store.check(&hash)? == Health::Good;
            if in_lock && !in_spec {
                if !stored {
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
            if damaged(store, &placed, rel.as_deref(), lock.as_ref(), &meta)? {
                import.skipped.push(SkippedJar { path, why: WhySkipped::Damaged });
                continue;
            }
            if !stored && store.import(&path)? != hash {
                import.skipped.push(SkippedJar { path, why: WhySkipped::Changing });
                continue;
            }
            let file_name = name.to_str().and_then(|n| n.parse().ok());
            let taken: Vec<_> = import.added.iter().filter_map(|a| a.replaces.as_ref()).collect();
            let jar = Changed { mod_id: &meta.id, rel: rel.as_deref(), in_spec };
            let replaces = jar.replaces(store, &placed, &spec, lock.as_ref(), &file_name, &taken);
            if in_spec && replaces.is_none() {
                continue;
            }
            let already = lock.iter().flat_map(|l| &l.mods).find(|m| {
                let gone = replaces.as_ref() == Some(&m.key) || is_gone(m, &spec);
                m.mod_id.as_ref() == Some(&meta.id) && !gone
            });
            let already = already.map(|m| m.key.clone());
            new.push(ModSpec { file_name, ..ModSpec::new(key.clone()) });
            import.added.push(ImportedJar { path, key, mod_id: meta.id, already, replaces });
        }
        if !new.is_empty() {
            self.edit(|spec| {
                for (jar, new) in import.added.iter().zip(new) {
                    // It may be one that the spec has further down.
                    spec.mods.retain(|m| m.key != new.key);
                    match spec.mods.iter_mut().find(|m| Some(&m.key) == jar.replaces.as_ref()) {
                        // With the settings it had.
                        Some(m) => m.key = new.key,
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
        self.assemble_with(store, Assembly::default())
    }

    /// As [`assemble`](Self::assemble), as `how` says.
    pub fn assemble_with(&self, store: &Store, how: Assembly) -> Result<Assembled, Error> {
        let spec = self.spec()?;
        let lock = self.lock()?;
        let folders = folders(lock.as_ref())?;
        let placed = match how.read_all {
            true => Placed::read(self)?.without_stamps(),
            false => Placed::read(self)?,
        };
        if how.dry_run {
            let mut done = Assembled::default();
            for folder in &folders {
                let path = self.game().join(folder.name);
                let plan = plan(store, folder, &path, &placed, &spec, lock.as_ref())?;
                done.set_aside.extend(plan.set_aside.into_iter().map(|(from, _)| from));
                done.removed.extend(plan.superseded);
                done.placed.extend(plan.place.into_iter().map(|(_, to)| to));
            }
            return Ok(done);
        }
        self.take_in(store, &folders, &placed)?;
        check(store, folders.iter().flat_map(|f| &f.wanted).map(|w| (w.key, w.hash)))?;
        let mut plans = Vec::new();
        for folder in &folders {
            let path = self.game().join(folder.name);
            file::clean(&path);
            let mut todo = plan(store, folder, &path, &placed, &spec, lock.as_ref())?;
            // Nothing is removed for its stamp alone.
            if !todo.old_are_ours()? {
                let placed = placed.without_stamps();
                todo = plan(store, folder, &path, &placed, &spec, lock.as_ref())?;
            }
            plans.push(todo);
        }
        let mut new = Placed::new(plans.iter().flat_map(|p| p.placed.iter().cloned()));
        new.sync_new(&placed, &self.game());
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

impl Claim {
    /// Puts into the store what the lock wants that it lacks, or has damaged,
    /// from where the launcher placed it in `game/`, if it's there as it was.
    pub fn take_back(&self, store: &Store) -> Result<(), Error> {
        let lock = self.lock()?;
        let placed = Placed::read(self)?;
        self.take_in(store, &folders(lock.as_ref())?, &placed)
    }

    /// Puts into the store what it lacks that was placed in `game/` and is
    /// there still, as it was: when the folder was copied from another
    /// computer, such as an exported server, whose launcher placed it.
    fn take_in(&self, store: &Store, folders: &[Folder], placed: &Placed) -> Result<(), Error> {
        let wanted = folders.iter().flat_map(|f| &f.wanted).map(|w| w.hash);
        let mut seen = HashSet::new();
        for hash in wanted.filter(|hash| seen.insert(*hash)) {
            if store.check(&hash)? == Health::Good {
                continue;
            }
            for path in placed.paths(hash) {
                let mut at = self.game();
                at.extend(path.split('/'));
                // What isn't as it was is left to be found missing.
                if at.is_file() && hash_file(&at)? == hash {
                    store.import(&at)?;
                    break;
                }
            }
        }
        Ok(())
    }
}

/// The folders, and what the lock wants in them.
pub(crate) fn folders(lock: Option<&Lock>) -> Result<[Folder<'_>; 3], Error> {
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

fn plan(
    store: &Store,
    folder: &Folder,
    path: &Path,
    placed: &Placed,
    spec: &Spec,
    lock: Option<&Lock>,
) -> Result<Plan, Error> {
    let mut plan = Plan::default();
    let mut ours = Vec::new();
    let mut broken = Vec::new();
    // In lowercase, as some file systems don't tell the cases apart.
    let mut taken = HashSet::new();
    // Those there is nothing more to do about.
    let mut hashes = HashSet::new();
    for (name, is_file) in list(path)? {
        let at = path.join(&name);
        let found = match is_file {
            true => classify(store, folder, &name, &at, placed, spec, lock)?,
            false => Found::Theirs,
        };
        match found {
            // The pack has it there too, so it isn't for this to remove or replace.
            Found::Ours(file) if pack::has(lock, &file.path, &file.hash) => {
                taken.insert(name.to_string_lossy().to_lowercase());
                hashes.insert(file.hash);
            }
            Found::Ours(file) => ours.push((name, file)),
            Found::Superseded => plan.superseded.push(at),
            Found::Newer(was) => {
                taken.insert(name.to_string_lossy().to_lowercase());
                // Placed once more, it would be next to the new one. It stays
                // listed, so that this is known the next time.
                hashes.insert(was);
                let path = format!("{}/{}", folder.name, name.to_string_lossy());
                plan.placed.push(PlacedFile { path, hash: was, stamp: None });
            }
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
    let mut names = HashSet::new();
    for wanted in folder.wanted.iter().filter(|w| hashes.insert(w.hash)) {
        let name = free(&taken, file_names(wanted, folder.extension));
        taken.insert(name.to_lowercase());
        let there = ours.iter().find(|(n, file)| *n == *name && file.hash == wanted.hash);
        if there.is_none() {
            plan.place.push((wanted.hash, path.join(&name)));
        }
        plan.placed.push(PlacedFile {
            path: format!("{}/{name}", folder.name),
            hash: wanted.hash,
            stamp: there.and_then(|(_, file)| file.stamp.clone()),
        });
        names.insert((OsString::from(name), wanted.hash));
    }
    let old = ours.into_iter().map(|(name, file)| (name, file.hash));
    let old = old.filter(|file| !names.contains(file));
    plan.old = old.map(|(name, hash)| (path.join(name), hash)).collect();
    plan.folder = path.to_owned();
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
        && let Some(file) = placed.unchanged(rel, at)?
    {
        return Ok(Found::Ours(file));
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
    let jar = read(at)?;
    if let Ok(Jar::Read(meta)) = &jar
        && damaged(store, placed, rel.as_deref(), lock, meta)?
    {
        return Ok(Found::Broken);
    }
    Ok(match jar {
        Ok(Jar::Read(meta)) => {
            let local = |m: &ModSpec| matches!(&m.key, ModKey::Local(h) if **h == hash);
            let active =
                |m: &LockedMod| m.status == Status::Active && m.mod_id.as_ref() == Some(&meta.id);
            let imported = stored && spec.mods.iter().any(local);
            match mods.iter().find(|m| imported && active(m)) {
                // Both would be loaded if it was neither of these.
                Some(m) => {
                    let was_here = |was: &FileHash| {
                        rel.is_some_and(|rel| placed.hashes(&rel).any(|hash| hash == *was))
                    };
                    let was = m.file.filter(|was| is_gone(m, spec) && was_here(was));
                    was.map_or(Found::Superseded, Found::Newer)
                }
                None => Found::Theirs,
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
    for (path, _) in plan.old {
        file::delete(&path)?;
    }
    if !plan.place.is_empty() {
        fs::create_dir_all(&plan.folder).map_err(file::error(&plan.folder))?;
    }
    for (hash, to) in plan.place {
        file::place(store, &hash, &to)?;
        done.placed.push(to);
    }
    // Before `instance.placed` forgets the old ones. Also if a crash is why
    // there was nothing to do.
    match plan.folder.is_dir() {
        true => file::sync(&plan.folder),
        false => Ok(()),
    }
}

/// What a file may be called, best first.
pub(crate) fn file_names(wanted: &Wanted, extension: &str) -> impl Iterator<Item = String> {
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

pub(crate) fn free(taken: &HashSet<String>, mut names: impl Iterator<Item = String>) -> String {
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
