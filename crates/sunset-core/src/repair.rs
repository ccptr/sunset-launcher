// SPDX-License-Identifier: GPL-2.0-or-later
//! Reading everything an instance uses, as installed, and replacing what isn't
//! as it should be (ARCHITECTURE.md, Repairing).

use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::Arc;

use sunset_instance::{Assembled, Assembly, Claim, InstanceId};
use sunset_launch::{Check, Checked, Kept, LaunchEvent};
use sunset_mojang::Platform;
use sunset_store::Health;
use sunset_types::{FileHash, Group, Lock, ModKey, PackPath, PackStatus, Spec, Status, VersionId};

use crate::catalog::Known;
use crate::jobs::{EventKind, JobCtx, Step};
use crate::launch::{self, CHECKING_EVERY, LaunchError};
use crate::update::{self, UpdateError};
use crate::{Launcher, pack, standalone};

/// What [`Launcher::repair`](crate::Launcher::repair) does.
#[derive(Debug, Clone, Default)]
pub struct RepairOptions {
    /// Only say what isn't as it should be, changing nothing and downloading
    /// nothing.
    pub report_only: bool,
    /// What was read by the repairs this one goes with, which isn't read again:
    /// those of one `sunset repair`, which share Mojang's files and the store.
    pub checked: Arc<Checked>,
}

#[derive(Debug, thiserror::Error)]
pub enum RepairError {
    #[error("{0} isn't installed yet: there is nothing to repair")]
    NotInstalled(InstanceId),
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    /// Getting the store's files again.
    #[error(transparent)]
    Download(#[from] UpdateError),
    #[error("it was cancelled")]
    Cancelled,
}

/// What a repair found, and did unless it only reported.
#[derive(Debug, Default)]
pub struct Repaired {
    /// Whether it only reported, changing nothing.
    pub report_only: bool,
    /// Files in the store that the lock has, and weren't as they should be.
    pub stored: Vec<StoredFile>,
    /// What was done to `mods/`, `resourcepacks/` and `shaderpacks/`, or would
    /// be. `None` if nothing could be, as the store still lacks files.
    pub assembled: Option<Assembled>,
    /// Mojang's files, the loader's, Java's and a standalone server's own that
    /// were there, but not as they should be.
    pub damaged: Vec<PathBuf>,
    /// Those that weren't there.
    pub missing: Vec<PathBuf>,
    /// Those that couldn't be replaced, and why. Windows won't replace a file
    /// that is in use.
    pub unreplaced: Vec<(PathBuf, String)>,
    /// Why the game's files, Java or a standalone server's couldn't all be
    /// checked or replaced.
    pub game: Option<LaunchError>,
}

impl Repaired {
    /// Whether everything was as it should be.
    pub fn all_good(&self) -> bool {
        let assembled = self.assembled.as_ref();
        self.stored.is_empty()
            && assembled.is_some_and(|a| a.set_aside.is_empty() && a.placed.is_empty())
            && self.damaged.is_empty()
            && self.missing.is_empty()
            && self.unreplaced.is_empty()
            && self.game.is_none()
    }

    /// Whether everything is as it should be now: it was, or was repaired.
    pub fn is_whole(&self) -> bool {
        if self.report_only {
            return self.all_good();
        }
        self.stored.iter().all(|f| f.repaired)
            && self.assembled.is_some()
            && self.unreplaced.is_empty()
            && self.game.is_none()
    }
}

/// A file in the store that the lock has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub of: Of,
    pub hash: FileHash,
    /// As it was found.
    pub health: Health,
    /// Whether it's as it should be now.
    pub repaired: bool,
}

/// What a file in the store is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Of {
    /// A mod's, resource pack's or shader pack's.
    Content(ModKey),
    /// One the pack puts at that path.
    PackFile(PackPath),
}

pub(crate) fn repair(
    launcher: &Launcher,
    claim: &Claim,
    options: &RepairOptions,
    ctx: &JobCtx,
) -> Result<Repaired, RepairError> {
    let spec = claim.spec()?;
    let lock = claim.lock()?.ok_or_else(|| RepairError::NotInstalled(claim.id().clone()))?;
    let fix = !options.report_only;
    let mut repaired = Repaired { report_only: !fix, ..Repaired::default() };

    repaired.stored = stored(launcher, claim, &spec, &lock, options, ctx)?;

    ctx.send(EventKind::Step(Step::Assembling));
    let how = Assembly { read_all: true, dry_run: !fix };
    repaired.assembled = match claim.assemble_with(launcher.store(), how) {
        Ok(assembled) => Some(assembled),
        // What isn't in the store can't be placed. That is said already.
        Err(sunset_instance::Error::BadFiles(_)) => None,
        Err(e) => return Err(e.into()),
    };
    if ctx.cancel().is_cancelled() {
        return Err(RepairError::Cancelled);
    }

    ctx.send(EventKind::Step(Step::Preparing));
    let check = match fix {
        true => Check::Full(&options.checked),
        false => Check::Report(&options.checked),
    };
    let mut found = |event| match event {
        LaunchEvent::Damaged { path, .. } => repaired.damaged.push(path),
        LaunchEvent::Missing { path, .. } => repaired.missing.push(path),
        LaunchEvent::Unreplaced { path, error, .. } => repaired.unreplaced.push((path, error)),
        _ => {}
    };
    let mut kept = Kept::default();
    let checked = game(launcher, claim, &spec, &lock, check, &mut found, &mut kept, ctx);
    repaired.damaged.extend(kept.damaged);
    repaired.missing.extend(kept.missing);
    match checked {
        Ok(()) => {}
        Err(LaunchError::Cancelled) => return Err(RepairError::Cancelled),
        Err(e) => repaired.game = Some(e),
    }
    Ok(repaired)
}

/// Reads the files of the lock's version, Java's and a standalone server's own,
/// as `check` says. What a standalone server's folder has that isn't as it
/// should be goes in `kept`.
#[expect(clippy::too_many_arguments, reason = "all of a repair's context")]
fn game(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    lock: &Lock,
    check: Check,
    found: &mut dyn FnMut(LaunchEvent),
    kept: &mut Kept,
    ctx: &JobCtx,
) -> Result<(), LaunchError> {
    let files = launch::game_files(launcher, spec, lock)?;
    let java = launch::java(launcher, spec)?;
    let platform = Platform::current().ok_or(LaunchError::Platform)?;
    let wanted = match standalone::is_standalone(spec) {
        true => {
            let options = launcher.settings().java(spec);
            let server = launch::prepare_checking(launcher, ctx, check, found, |c| {
                files.server_folder(&options, c)
            })?;
            *kept = standalone::place(&server, lock, &claim.game(), claim.own(), check)?;
            server.java
        }
        false => {
            let game = launch::prepare_checking(launcher, ctx, check, found, |c| files.prepare(c))?;
            game.version.java_version
        }
    };
    launch::prepare_checking(launcher, ctx, check, found, |c| java.prepare(c, &platform, &wanted))?;
    Ok(())
}

/// A file the lock has in the store, and what it can be got again by.
struct Target<'a> {
    of: Of,
    hash: FileHash,
    /// The platform's version it is the file of.
    version: Option<(&'a ModKey, &'a VersionId)>,
    /// Whether the pack has it, so it comes from the pack's file or what that
    /// names.
    packs: bool,
}

/// What the lock has active in the store, each file once.
fn targets(lock: &Lock) -> Vec<Target<'_>> {
    let mut targets: Vec<Target> = Vec::new();
    let platform = |key: &ModKey| matches!(key, ModKey::Modrinth(_) | ModKey::CurseForge(_));
    let mods = lock.mods.iter().filter(|m| m.status == Status::Active);
    for m in mods {
        let Some(hash) = m.file else { continue };
        let version = m.version_id.as_ref().filter(|_| platform(&m.key)).map(|id| (&m.key, id));
        let packs = m.group == Group::Pack;
        targets.push(Target { of: Of::Content(m.key.clone()), hash, version, packs });
    }
    let content = lock.resource_packs.iter().chain(&lock.shader_packs);
    for c in content.filter(|c| c.status == Status::Active) {
        let Some(hash) = c.file else { continue };
        let version = c.version_id.as_ref().filter(|_| platform(&c.key)).map(|id| (&c.key, id));
        targets.push(Target { of: Of::Content(c.key.clone()), hash, version, packs: false });
    }
    let pack = lock.pack.iter().filter(|p| p.status == PackStatus::Active);
    for file in pack.flat_map(|p| &p.files) {
        let of = Of::PackFile(file.path.clone());
        targets.push(Target { of, hash: file.hash, version: None, packs: true });
    }
    let mut seen = std::collections::HashSet::new();
    targets.retain(|t| seen.insert(t.hash));
    targets
}

/// Reads every file the lock has in the store, and unless it only reports,
/// gets back those that aren't as they should be: from where they were placed
/// if they're there as they were, else from their platforms.
fn stored(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    lock: &Lock,
    options: &RepairOptions,
    ctx: &JobCtx,
) -> Result<Vec<StoredFile>, RepairError> {
    let store = launcher.store();
    let targets = targets(lock);
    ctx.send(EventKind::Step(Step::Checking));
    let of = targets.len();
    let mut bad = Vec::new();
    for (done, target) in targets.iter().enumerate() {
        if ctx.cancel().is_cancelled() {
            return Err(RepairError::Cancelled);
        }
        if done % CHECKING_EVERY == 0 {
            ctx.send(EventKind::Progress { done, of });
        }
        let path = store.path(&target.hash);
        if options.checked.has(&path) {
            continue;
        }
        let health = store.verify(&target.hash)?;
        options.checked.add(&path);
        if health != Health::Good {
            bad.push((target, health));
        }
    }
    ctx.send(EventKind::Progress { done: of, of });
    if options.report_only || bad.is_empty() {
        let found = bad.into_iter().map(|(t, health)| StoredFile {
            of: t.of.clone(),
            hash: t.hash,
            health,
            repaired: false,
        });
        return Ok(found.collect());
    }

    claim.take_back(store)?;
    let mut still = Vec::new();
    for (target, _) in &bad {
        if store.check(&target.hash)? != Health::Good {
            still.push(*target);
        }
    }
    if !still.is_empty() {
        ctx.send(EventKind::Step(Step::Fetching));
        download(launcher, spec, lock, &still, ctx)?;
    }
    let mut found = Vec::new();
    for (target, health) in bad {
        let repaired = store.check(&target.hash)? == Health::Good;
        found.push(StoredFile { of: target.of.clone(), hash: target.hash, health, repaired });
    }
    Ok(found)
}

/// Downloads into the store the files of `targets`, asking their platforms
/// only about the versions the lock has. What can't be had is left to be
/// found still missing or damaged.
fn download(
    launcher: &Launcher,
    spec: &Spec,
    lock: &Lock,
    targets: &[&Target],
    ctx: &JobCtx,
) -> Result<(), RepairError> {
    let (sources, store) = (launcher.sources(), launcher.store());
    let curseforge = |key: &ModKey| matches!(key, ModKey::CurseForge(_));
    let mut known = Known::default();

    let mut ids: Vec<(ModKey, VersionId)> = Vec::new();
    for (key, id) in targets.iter().filter(|t| !t.packs).filter_map(|t| t.version) {
        if !ids.iter().any(|(k, i)| k == key && i == id) {
            ids.push((key.clone(), id.clone()));
        }
    }
    let pack = lock.pack.as_ref().filter(|p| p.status == PackStatus::Active);
    let pack = pack.filter(|_| targets.iter().any(|t| t.packs));
    let needs_key =
        ids.iter().any(|(key, _)| curseforge(key)) || pack.is_some_and(|p| curseforge(&p.key));
    if needs_key && !sources.curseforge() {
        return Err(UpdateError::NoKey(launcher.dirs().settings()).into());
    }
    if !ids.is_empty() {
        known.add_versions(store, sources.versions_by_id(&ids).map_err(UpdateError::from)?);
    }

    if let Some(pack) = pack {
        let ids = [(pack.key.clone(), pack.version_id.clone())];
        let found = sources.pack_versions_by_id(&ids).map_err(UpdateError::from)?;
        let found =
            found.into_iter().find(|r| r.key == pack.key && r.version.id == pack.version_id);
        if let Some(remote) = found {
            let zip = known.add_pack(store, remote);
            let zip = match zip {
                Some(hash) if store.verify(&hash)? == Health::Good => Some(hash),
                Some(hash) => {
                    update::download(launcher, &known, &[hash], ctx)?;
                    Some(hash)
                }
                None => {
                    let unhashed = [(&pack.key, &pack.version_id)];
                    update::download_with(launcher, &known, &[], &unhashed, ctx)?.first().copied()
                }
            };
            // Read again, what is inside it goes back into the store.
            let read = zip.filter(|zip| matches!(store.check(zip), Ok(Health::Good))).map(|zip| {
                let path = store.path(&zip);
                let file =
                    File::open(&path).map_err(|source| sunset_store::Error::File { path, source });
                file.map(|file| sunset_pack::read_pack(BufReader::new(file), store, spec.game.side))
            });
            // One that can't be read leaves its files missing, as they are.
            if let Some(Ok(pack_read)) = read.transpose()? {
                let looked_up = pack::look_up(sources, store, spec.game.side, pack_read);
                if let Ok(read) = looked_up.map_err(UpdateError::from)? {
                    known.add_read(&pack.version_id, read);
                }
            }
        }
    }

    let mut hashes = Vec::new();
    let mut unhashed: Vec<(&ModKey, &VersionId)> = Vec::new();
    for target in targets {
        if store.check(&target.hash)? == Health::Good {
            // The pack's file had it.
            continue;
        }
        if known.file(&target.hash).is_some() {
            hashes.push(target.hash);
            continue;
        }
        let by_id = match (&target.of, target.version) {
            (_, Some((key, id))) if known.unhashed(key, id).is_some() => Some((key, id)),
            (Of::PackFile(path), _) => known.waiting_at(path),
            _ => None,
        };
        if let Some(pair) = by_id.filter(|pair| !unhashed.contains(pair)) {
            unhashed.push(pair);
        }
    }
    if hashes.is_empty() && unhashed.is_empty() {
        return Ok(());
    }
    // Those that come under other hashes than the lock's stay in the store
    // unused, and those the lock has are found still missing.
    update::download_with(launcher, &known, &hashes, &unhashed, ctx)?;
    Ok(())
}
