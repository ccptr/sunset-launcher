// SPDX-License-Identifier: GPL-2.0-or-later
//! One instance's update: fetching, resolving, downloading, backing up and
//! committing (ARCHITECTURE.md, The update state machine).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sunset_instance::{Backup, Claim, Import, Kept, NotBackedUp};
use sunset_net::{BatchError, Checksum, Download, Event as NetEvent};
use sunset_resolve::{Blocker, Change, NeededFile, NeededKind, Plan, resolve};
use sunset_store::Health;
use sunset_types::{FileHash, Group, Lock, ModKey, PackStatus, Spec, Status, VersionId};

use crate::catalog::Known;
use crate::identify::{self, Tracking};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::launch::LaunchError;
use crate::pick_up;
use crate::standalone;
use crate::{Launcher, OptionalFile, Question};

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    /// Offline, or a platform is down. Nothing has changed.
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("{} can't be downloaded: {}", .file, .error.error)]
    Download { file: String, error: BatchError },
    #[error("{0} can't be updated yet")]
    NotYet(&'static str),
    /// Nothing has changed.
    #[error(
        "CurseForge needs an API key, and this build has none: give one as `api-key` under \
         `[curseforge]` in {}",
        .0.display()
    )]
    NoKey(PathBuf),
    /// Their authors only let people download them, from CurseForge's site,
    /// and they weren't: the wait for them was stopped, or there was nobody to
    /// ask. Nothing has changed.
    #[error("{}", manual_list(.0))]
    ManualDownloads(Vec<ManualDownload>),
    /// The folder downloads go to can't be watched for files only people can
    /// download, or there's none. Nothing has changed.
    #[error("{}", unwatched(.folder.as_deref(), .why, .files))]
    Unwatched { folder: Option<PathBuf>, why: String, files: Vec<ManualDownload> },
    #[error("the update was cancelled")]
    Cancelled,
    /// A bug in resolving.
    #[error("resolving asks for files again that it has been given")]
    AskedAgain,
    /// A standalone server's jars, for its folder. Nothing has changed.
    #[error("the server's jars can't be got: {0}")]
    Jars(Box<LaunchError>),
}

/// A file that only a person can download, as its author wishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualDownload {
    pub name: String,
    /// Where on its platform's site.
    pub page: String,
}

fn manual_list(files: &[ManualDownload]) -> String {
    let text = match files.len() {
        1 => "this file's author only lets people download it, and it wasn't:",
        _ => "these files' authors only let people download them, and they weren't:",
    };
    text.to_owned() + &pages(files)
}

fn unwatched(folder: Option<&Path>, why: &str, files: &[ManualDownload]) -> String {
    let (text, them) = match files.len() {
        1 => ("this file's author only lets people download it", "it"),
        _ => ("these files' authors only let people download them", "them"),
    };
    let folder = match folder {
        Some(folder) => format!("{} can't be watched for {them} ({why})", folder.display()),
        None => why.to_owned(),
    };
    format!("{text}, and {folder}:{}", pages(files))
}

fn pages(files: &[ManualDownload]) -> String {
    files.iter().map(|file| format!("\n  {} from {}", file.name, file.page)).collect()
}

/// A pack version whose file can't be read. The update goes on without it, so
/// the instance keeps the version it has, or gets the newest other one that
/// fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadablePack {
    pub pack: ModKey,
    /// The platform's name for the version.
    pub version: String,
    pub why: String,
}

/// What an update did.
#[derive(Debug)]
pub struct Updated {
    /// Jars the user put in `mods/`, taken in first.
    pub imported: Import,
    /// Files kept by a commit that a crash interrupted, and that this finished.
    pub recovered: Vec<Kept>,
    pub outcome: Outcome,
}

#[derive(Debug)]
pub enum Outcome {
    UpToDate {
        /// Why newer game versions weren't taken.
        passed_over: Vec<Blocker>,
    },
    /// Nothing changed: a rollback holds the instance until it's resumed.
    Held,
    /// Nothing changed, for these reasons.
    Blocked(Vec<Blocker>),
    /// Nothing changed: the game version would have, and the user didn't skip
    /// these worlds' backups.
    NotBackedUp(Arc<Vec<NotBackedUp>>),
    /// Nothing changed, as a question went unanswered.
    Unanswered,
    Changed(Box<Changed>),
}

#[derive(Debug)]
pub struct Changed {
    pub change: Change,
    /// What the user turned off of the pack's optional files.
    pub turned_off: Vec<String>,
    /// What the pack's new version has in `mods/` that isn't a jar there, which
    /// the loader wouldn't read.
    pub left_out: Vec<String>,
    /// What the pack's new version names on CurseForge that the launcher can't
    /// install, such as worlds and data packs, by file name.
    pub unsupported: Vec<String>,
    /// Made before the game version changed.
    pub backups: Vec<Backup>,
    /// The pack's files that were edited, and kept.
    pub kept: Vec<Kept>,
    /// Old backups, deleted afterwards.
    pub pruned: Vec<Backup>,
    /// Why a standalone server's jars and start scripts couldn't be made what
    /// the change has. They are at its next launch.
    pub unplaced: Option<Box<LaunchError>>,
}

pub(crate) fn update(
    launcher: &Launcher,
    claim: &Claim,
    ctx: &JobCtx,
) -> Result<Updated, UpdateError> {
    match plan(launcher, claim, ctx)? {
        Planned::Done(updated) => Ok(updated),
        Planned::Pending(pending) => {
            pending.download(launcher, ctx)?;
            pending.finish(launcher, claim, ctx)
        }
    }
}

/// How far an update gets without changing the instance.
pub(crate) enum Planned {
    Done(Updated),
    Pending(Box<Pending>),
}

/// A change that has been worked out, but not made.
pub(crate) struct Pending {
    imported: Import,
    recovered: Vec<Kept>,
    known: Known,
    pub change: Box<Change>,
    /// Added to `[pack] disabled` with the change.
    turned_off: Vec<String>,
    left_out: Vec<String>,
    unsupported: Vec<String>,
    /// The instance's, which keeps its jars in its folder if it's standalone.
    spec: Spec,
}

/// Takes in the user's jars, and works out what changes.
pub(crate) fn plan(
    launcher: &Launcher,
    claim: &Claim,
    ctx: &JobCtx,
) -> Result<Planned, UpdateError> {
    let store = launcher.store();
    let recovered = claim.recovered().to_vec();
    ctx.send(EventKind::Step(Step::Importing));
    let imported = claim.import(store)?;
    let mut spec = claim.spec()?;
    let lock = claim.lock()?;
    if lock.as_ref().is_some_and(|lock| lock.game.held) {
        return Ok(Planned::Done(Updated { imported, recovered, outcome: Outcome::Held }));
    }

    ctx.send(EventKind::Step(Step::Fetching));
    let found = identify::identify(launcher, &spec, &identify::candidates(&spec))?;
    if !found.is_empty() {
        let Some(tracking) = answer(ctx, ctx.ask(found.clone(), Question::Track))? else {
            let outcome = Outcome::Unanswered;
            return Ok(Planned::Done(Updated { imported, recovered, outcome }));
        };
        if tracking != Tracking::Later {
            claim.edit(|spec| identify::apply(spec, &found, &tracking))?;
            spec = claim.spec()?;
        }
    }
    let mut known = Known::fetch(launcher, &spec, lock.as_ref(), ctx.cancel())?;

    ctx.send(EventKind::Step(Step::Resolving));
    let mut given = HashSet::new();
    let mut asked = false;
    let mut turned_off = Vec::new();
    let change = loop {
        let files = match resolve(&spec, lock.as_ref(), &known) {
            Plan::NeedsFiles(files) => files,
            Plan::UpToDate { passed_over } => {
                // What the lock has already: only the answer is new.
                turn_off(claim, &turned_off)?;
                let outcome = Outcome::UpToDate { passed_over };
                return Ok(Planned::Done(Updated { imported, recovered, outcome }));
            }
            Plan::Blocked(why) => {
                let outcome = Outcome::Blocked(why);
                return Ok(Planned::Done(Updated { imported, recovered, outcome }));
            }
            Plan::Change(change) => {
                // Once, about the pack version it comes to.
                let new = match asked {
                    true => Vec::new(),
                    false => new_optional(&known, &spec, lock.as_ref(), &change.lock),
                };
                asked = true;
                if !new.is_empty() {
                    let Some(off) = answer(ctx, ctx.ask(new, Question::Optional))? else {
                        let outcome = Outcome::Unanswered;
                        return Ok(Planned::Done(Updated { imported, recovered, outcome }));
                    };
                    if !off.is_empty() {
                        if let Some(pack) = &mut spec.pack {
                            pack.disabled.extend(off.iter().cloned());
                        }
                        turned_off = off;
                        continue;
                    }
                }
                // Only what is installed, once the user has chosen.
                match get_waiting(launcher, &mut known, &spec, &change, ctx)? {
                    true => continue,
                    false => break change,
                }
            }
        };
        give(launcher, &mut known, &spec, &files, &mut given, ctx)?;
    };
    let notes = match (&change.lock.pack, lock.as_ref().and_then(|l| l.pack.as_ref())) {
        (Some(new), old) if old.is_none_or(|old| old.version_id != new.version_id) => {
            known.notes(&new.version_id)
        }
        _ => None,
    };
    let left_out = notes.map_or_else(Vec::new, |n| n.left_out.clone());
    let unsupported = notes.map_or_else(Vec::new, |n| n.unsupported.clone());
    let pending =
        Pending { imported, recovered, known, change, turned_off, left_out, unsupported, spec };
    Ok(Planned::Pending(Box::new(pending)))
}

/// Gets resolving the files it needs to go on: downloads them, and reads
/// them into `known`. `given` are those it has had before.
pub(crate) fn give(
    launcher: &Launcher,
    known: &mut Known,
    spec: &Spec,
    files: &[NeededFile],
    given: &mut HashSet<(ModKey, VersionId)>,
    ctx: &JobCtx,
) -> Result<(), UpdateError> {
    let store = launcher.store();
    if files.is_empty() || !files.iter().all(|f| given.insert((f.key.clone(), f.version.clone()))) {
        return Err(UpdateError::AskedAgain);
    }
    let file = |f: &NeededFile| match f.kind {
        NeededKind::Pack => known.pack_file(&f.version),
        _ => known.version_file(&f.key, &f.version),
    };
    let found: Vec<_> = files.iter().filter_map(|f| Some((f, file(f)?))).collect();
    // Those whose SHA-512 is only known once they are downloaded.
    let unhashed: Vec<&NeededFile> = files
        .iter()
        .filter(|f| file(f).is_none() && known.unhashed(&f.key, &f.version).is_some())
        .collect();
    if found.is_empty() && unhashed.is_empty() {
        return Err(UpdateError::AskedAgain);
    }
    // A pack read before needn't be downloaded again.
    let before: Vec<_> = found
        .iter()
        .map(|(f, hash)| match f.kind {
            NeededKind::Pack => sunset_pack::read_before(store, hash, spec.game.side),
            _ => None,
        })
        .collect();
    let hashes: Vec<FileHash> = found
        .iter()
        .zip(&before)
        .filter(|(_, before)| before.is_none())
        .map(|((_, hash), _)| *hash)
        .collect();
    let pairs: Vec<(&ModKey, &VersionId)> = unhashed.iter().map(|f| (&f.key, &f.version)).collect();
    let hashed = download_with(launcher, known, &hashes, &pairs, ctx)?;
    ctx.send(EventKind::Step(Step::Resolving));
    let mut packs = Vec::new();
    let hashed = unhashed.into_iter().zip(hashed).map(|(f, hash)| {
        known.hashed(&f.key, &f.version, hash);
        (f, hash, None)
    });
    let all: Vec<_> = hashed.collect();
    let found = found.into_iter().zip(before).map(|((f, hash), before)| (f, hash, before));
    for (f, hash, before) in all.into_iter().chain(found) {
        match f.kind {
            NeededKind::Pack => packs.push((f, hash, before)),
            _ => known.read(store, &hash)?,
        }
    }
    let (sources, side) = (launcher.sources(), spec.game.side);
    for (f, hash, before) in packs {
        let read = before.unwrap_or_else(|| sunset_pack::read_stored(store, &hash, side));
        let (key, id, cancel) = (&f.key, &f.version, ctx.cancel());
        if let Some(unreadable) = known.read_pack(sources, store, spec, key, id, read, cancel)? {
            ctx.send(EventKind::UnreadablePack(unreadable));
        }
    }
    Ok(())
}

/// Downloads the files of the pack version `change` comes to that wait for
/// their SHA-512s (CurseForge's resource and shader packs), so that they're
/// in its contents. `false` if there are none.
fn get_waiting(
    launcher: &Launcher,
    known: &mut Known,
    spec: &Spec,
    change: &Change,
    ctx: &JobCtx,
) -> Result<bool, UpdateError> {
    let (Some(pack), Some(locked)) = (&spec.pack, &change.lock.pack) else { return Ok(false) };
    if locked.status != PackStatus::Active {
        return Ok(false);
    }
    let waiting = known.waiting(&locked.version_id, &pack.disabled);
    if waiting.is_empty() {
        return Ok(false);
    }
    let pairs: Vec<(&ModKey, &VersionId)> = waiting.iter().map(|(k, id)| (k, id)).collect();
    let hashed = download_with(launcher, known, &[], &pairs, ctx)?;
    ctx.send(EventKind::Step(Step::Resolving));
    for ((key, id), hash) in waiting.iter().zip(hashed) {
        known.hashed(key, id, hash);
    }
    Ok(true)
}

/// The optional files of the pack version `new` comes to that weren't asked
/// about before: those neither turned off, turned back on, nor in the old lock.
fn new_optional(known: &Known, spec: &Spec, old: Option<&Lock>, new: &Lock) -> Vec<OptionalFile> {
    let (Some(pack), Some(locked)) = (&spec.pack, &new.pack) else { return Vec::new() };
    if locked.status != PackStatus::Active {
        return Vec::new();
    }
    let Some(notes) = known.notes(&locked.version_id) else { return Vec::new() };
    let old = old.filter(|old| old.pack.as_ref().is_some_and(|p| p.key == pack.key));
    let had = |id: &str| {
        old.is_some_and(|old| {
            let mods = old.mods.iter().filter(|m| m.group == Group::Pack);
            let files = old.pack.iter().flat_map(|p| &p.files);
            mods.map(|m| m.key.to_string())
                .chain(files.map(|f| f.path.to_string()))
                .any(|x| x == id)
        })
    };
    let chosen = |id: &String| pack.disabled.contains(id) || pack.enabled.contains(id);
    let new = notes.optional.iter().filter(|o| !chosen(&o.id) && !had(&o.id));
    new.cloned().collect()
}

impl Pending {
    /// Gets the new files into the store. The instance doesn't change, so a game
    /// may be running.
    pub fn download(&self, launcher: &Launcher, ctx: &JobCtx) -> Result<(), UpdateError> {
        download(launcher, &self.known, &files(&self.change.lock), ctx)?;
        if standalone::is_standalone(&self.spec) {
            let jars = standalone::server_folder(launcher, &self.spec, &self.change.lock, ctx);
            jars.map_err(|e| match e {
                LaunchError::Cancelled => UpdateError::Cancelled,
                e => UpdateError::Jars(Box::new(e)),
            })?;
        }
        Ok(())
    }

    /// Backs up worlds if the game version changes, and makes the change. Not
    /// while the game is running.
    pub fn finish(
        self,
        launcher: &Launcher,
        claim: &Claim,
        ctx: &JobCtx,
    ) -> Result<Updated, UpdateError> {
        let Self { imported, recovered, change, turned_off, left_out, unsupported, spec, .. } =
            self;
        let mut backups = Vec::new();
        if change.diff.game.is_some() {
            match back_up(claim, ctx)? {
                Ok(made) => backups = made,
                Err(outcome) => return Ok(Updated { imported, recovered, outcome }),
            }
        }

        if ctx.cancel().is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        ctx.send(EventKind::Step(Step::Committing));
        turn_off(claim, &turned_off)?;
        let store = launcher.store();
        let kept = claim.commit(store, change.lock.clone())?;
        let pruned = prune(launcher, claim, &backups)?;
        let unplaced = place(launcher, claim, &spec, &change.lock, ctx);
        let change = *change;
        let changed =
            Changed { change, turned_off, left_out, unsupported, backups, kept, pruned, unplaced };
        Ok(Updated { imported, recovered, outcome: Outcome::Changed(Box::new(changed)) })
    }
}

/// Brings a standalone server's jars to `lock`, once it's committed: why
/// not, if they couldn't be.
pub(crate) fn place(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    lock: &Lock,
    ctx: &JobCtx,
) -> Option<Box<LaunchError>> {
    if !standalone::is_standalone(spec) {
        return None;
    }
    ctx.send(EventKind::Step(Step::Preparing));
    standalone::keep(launcher, claim, spec, lock, ctx).err().map(Box::new)
}

/// Adds what the user turned off to `[pack] disabled`.
fn turn_off(claim: &Claim, off: &[String]) -> Result<(), UpdateError> {
    if off.is_empty() {
        return Ok(());
    }
    claim.edit(|spec| {
        if let Some(pack) = &mut spec.pack {
            let new: Vec<String> =
                off.iter().filter(|d| !pack.disabled.contains(d)).cloned().collect();
            pack.disabled.extend(new);
        }
    })?;
    Ok(())
}

/// The files of what is active, the pack's included.
pub(crate) fn files(lock: &Lock) -> Vec<FileHash> {
    let mods = lock.mods.iter().filter(|m| m.status == Status::Active).map(|m| m.file);
    let content = lock.resource_packs.iter().chain(&lock.shader_packs);
    let content = content.filter(|c| c.status == Status::Active).map(|c| c.file);
    let pack = lock.pack.iter().filter(|p| p.status == PackStatus::Active);
    let pack = pack.flat_map(|p| &p.files).map(|f| Some(f.hash));
    mods.chain(content).chain(pack).flatten().collect()
}

/// Gets into the store those that aren't there, or are damaged. Those that can't
/// be downloaded, such as the user's own, are left to be found missing.
pub(crate) fn download(
    launcher: &Launcher,
    known: &Known,
    hashes: &[FileHash],
    ctx: &JobCtx,
) -> Result<(), UpdateError> {
    download_with(launcher, known, hashes, &[], ctx).map(drop)
}

/// As [`download`], and also the files of `unhashed`, whose SHA-512s aren't
/// known: they are checked by what their platform gives, and their SHA-512s
/// are given back, in order. Files only a person can download are waited for
/// once the others are downloaded.
pub(crate) fn download_with(
    launcher: &Launcher,
    known: &Known,
    hashes: &[FileHash],
    unhashed: &[(&ModKey, &VersionId)],
    ctx: &JobCtx,
) -> Result<Vec<FileHash>, UpdateError> {
    let store = launcher.store();
    let mut downloads: Vec<Download> = Vec::new();
    let mut names = Vec::new();
    let mut by_hand = Vec::new();
    for hash in hashes {
        let Some(file) = known.file(hash) else { continue };
        let to = store.path(hash);
        let queued = downloads.iter().any(|d| d.to == to) || by_hand.contains(&file);
        if !queued && store.check(hash)? != Health::Good {
            match file.manual() {
                Some(_) => by_hand.push(file),
                None => {
                    downloads.push(file.download(to));
                    names.push(file.name.clone());
                }
            }
        }
    }
    // Downloaded where they can't be mistaken for anything before they are
    // checked.
    let mut via = Vec::new();
    for (key, id) in unhashed {
        let file = known.unhashed(key, id).ok_or(UpdateError::AskedAgain)?;
        via.push(match file.manual() {
            Some(_) => {
                by_hand.push(file);
                Via::ByHand(by_hand.len() - 1)
            }
            None => {
                let at = Incoming(store.incoming(), file.checksum);
                downloads.push(file.download(at.0.clone()));
                names.push(file.name.clone());
                Via::Incoming(at)
            }
        });
    }
    if !downloads.is_empty() {
        get(launcher, &downloads, &names, ctx)?;
    }
    let picked = match by_hand.is_empty() {
        true => Vec::new(),
        false => pick_up::pick_up(launcher, &by_hand, ctx)?,
    };
    let mut hashed = Vec::new();
    for via in &via {
        let at = match via {
            Via::ByHand(n) => {
                hashed.push(picked[*n]);
                continue;
            }
            Via::Incoming(at) => at,
        };
        let hash = sunset_store::hash_file(&at.0)?;
        store.adopt(&at.0, &hash)?;
        if let Checksum::Sha1(sha1) = at.1 {
            store.keep_sha1(&sha1, &hash);
        }
        hashed.push(hash);
    }
    Ok(hashed)
}

/// How a file of unknown SHA-512 gets into the store.
enum Via {
    Incoming(Incoming),
    /// The nth of those picked up.
    ByHand(usize),
}

/// A file being downloaded into the store's `incoming/`, removed if it's left
/// there, and what it's checked by.
struct Incoming(PathBuf, Checksum);

impl Drop for Incoming {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn get(
    launcher: &Launcher,
    downloads: &[Download],
    names: &[String],
    ctx: &JobCtx,
) -> Result<(), UpdateError> {
    ctx.send(EventKind::Step(Step::Downloading));
    let of = downloads.len();
    let mut done = 0;
    ctx.send(EventKind::Progress { done, of });
    let mut on_event = |event| {
        if let NetEvent::Finished { .. } = event {
            done += 1;
            ctx.send(EventKind::Progress { done, of });
        }
    };
    let sources = launcher.sources();
    sources.download(downloads, ctx.cancel(), &mut on_event).map_err(|error| {
        match error.index.and_then(|i| names.get(i)) {
            Some(file) => UpdateError::Download { file: file.clone(), error },
            None => UpdateError::Cancelled,
        }
    })
}

/// Deletes old backups, if `made` are new ones.
pub(crate) fn prune(
    launcher: &Launcher,
    claim: &Claim,
    made: &[Backup],
) -> Result<Vec<Backup>, sunset_instance::Error> {
    if made.is_empty() {
        return Ok(Vec::new());
    }
    let settings = launcher.settings().backups(&claim.spec()?);
    claim.prune(settings.keep, settings.size_budget.map(|size| size.0))
}

/// Backs up every world the user doesn't skip. `Err` with why the update stops
/// instead.
pub(crate) fn back_up(
    claim: &Claim,
    ctx: &JobCtx,
) -> Result<Result<Vec<Backup>, Outcome>, UpdateError> {
    let worlds = claim.worlds()?;
    if worlds.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let Some(mut skip) = answer(ctx, ctx.ask(worlds, Question::BackUp))? else {
        return Ok(Err(Outcome::Unanswered));
    };
    loop {
        if ctx.cancel().is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        ctx.send(EventKind::Step(Step::BackingUp));
        match claim.back_up(|world| skip.contains(&world.name)) {
            Ok(made) => return Ok(Ok(made)),
            Err(sunset_instance::Error::NotBackedUp(not)) => {
                let not = Arc::new(not);
                let names: Vec<OsString> = not.iter().map(|n| n.world.clone()).collect();
                match answer(ctx, ctx.ask(not.clone(), Question::NotBackedUp))? {
                    Some(true) => skip.extend(names),
                    Some(false) => return Ok(Err(Outcome::NotBackedUp(not))),
                    None => return Ok(Err(Outcome::Unanswered)),
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// An answer, if there was one. Without one, the job was cancelled or nobody
/// answered.
fn answer<A>(ctx: &JobCtx, answer: Option<A>) -> Result<Option<A>, UpdateError> {
    match (answer, ctx.cancel().is_cancelled()) {
        (_, true) => Err(UpdateError::Cancelled),
        (answer, false) => Ok(answer),
    }
}
