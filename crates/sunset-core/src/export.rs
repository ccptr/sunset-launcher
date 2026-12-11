// SPDX-License-Identifier: GPL-2.0-or-later
//! A server in a folder of its own, made from an instance, which runs on a
//! computer without the launcher and without a network (ARCHITECTURE.md,
//! Exporting a server).

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use sunset_instance::{Claim, place_lock};
use sunset_resolve::{Blocker, Plan, resolve};
use sunset_types::{
    GamePolicy, Group, Loader, LoaderPolicy, LoaderSpec, Lock, PackPolicy, PackSpec, Side, Spec,
    VersionPolicy,
};

use crate::Launcher;
use crate::add::eula;
use crate::catalog::Known;
use crate::jobs::{EventKind, JobCtx, Step};
use crate::launch::{self, LaunchError};
use crate::update::{self, UpdateError};

/// What the launcher puts at the top of the folder, so the instance's are left
/// out. Its `eula.txt` is accepted for whoever runs the server only if the
/// export says so. A portable server's own files are in `sunset/`.
const OURS: [&str; 6] =
    ["libraries", "versions", "start.sh", "start.bat", "eula.txt", sunset_instance::OURS];
/// What a server writes for itself, which isn't copied: what it printed, and
/// what Fabric works out when it starts.
const ITS_OWN: [&str; 3] = ["logs", "crash-reports", ".fabric"];
/// Where mods keep their settings.
const CONFIG: &str = "config";

/// What front ends can choose for one export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Accept Minecraft's EULA for whoever runs the server, in an `eula.txt`.
    /// Without one, the server asks for it when it's first started.
    pub accept_eula: bool,
    /// For a client, its `config/` as well, with what the player changed
    /// there, but without what its pack has otherwise for a server, or only for
    /// clients: the pack's server files stay. A server's is always copied.
    pub config: bool,
}

/// A server folder that was made.
#[derive(Debug)]
pub struct Exported {
    pub folder: PathBuf,
    /// What the server has: the instance's lock, or for a client, what its
    /// versions come to on a server.
    pub lock: Lock,
    /// The oldest Java that runs it.
    pub java: u32,
    /// The instance's files that aren't in the folder, by their paths: the
    /// launcher's own are in their place, or they're `eula.txt`, or in a
    /// client's `config/`, its pack has them otherwise for a server, or only
    /// for clients.
    pub left_out: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    Instance(sunset_instance::Error),
    #[error("{} is there already", .0.display())]
    Exists(PathBuf),
    /// It would be copied into itself.
    #[error("{} is in the instance's game folder", .0.display())]
    Inside(PathBuf),
    #[error("the instance isn't installed yet: update or launch it first")]
    NotInstalled,
    #[error(transparent)]
    Update(#[from] UpdateError),
    /// What keeps a client's versions from running on a server.
    #[error("the instance's versions don't come to a server")]
    Blocked(Vec<Blocker>),
    #[error(transparent)]
    Launch(Box<LaunchError>),
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("the export was cancelled")]
    Cancelled,
}

impl From<LaunchError> for ExportError {
    fn from(e: LaunchError) -> Self {
        Self::Launch(Box::new(e))
    }
}

impl From<sunset_instance::Error> for ExportError {
    fn from(e: sunset_instance::Error) -> Self {
        match e {
            sunset_instance::Error::Cancelled => Self::Cancelled,
            e => Self::Instance(e),
        }
    }
}

fn file_error(path: &Path) -> impl FnOnce(io::Error) -> ExportError {
    let path = path.to_owned();
    |source| ExportError::File { path, source }
}

pub(crate) fn export(
    launcher: &Launcher,
    claim: &Claim,
    to: &Path,
    options: &ExportOptions,
    ctx: &JobCtx,
) -> Result<Exported, ExportError> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(ExportError::Exists(to.to_owned()));
    }
    if inside(to, &claim.game()) {
        return Err(ExportError::Inside(to.to_owned()));
    }
    let spec = claim.spec()?;
    let installed = claim.lock()?.ok_or(ExportError::NotInstalled)?;
    let side = spec.game.side;
    let (spec, lock) = match side {
        Side::Server => (spec, installed.clone()),
        Side::Client => for_server(launcher, &spec, &installed, ctx)?,
    };

    ctx.send(EventKind::Step(Step::Preparing));
    let files = launch::game_files(launcher, &spec, &lock)?;
    let java = launcher.settings().java(&spec);
    let server = launch::prepare(launcher, ctx, |c| files.server_folder(&java, c))?;
    let about = about(&lock);
    let start_bat = server.start_bat(&about).map_err(LaunchError::Prepare)?;
    let start_sh = server.start_sh(&about);

    ctx.send(EventKind::Step(Step::Exporting));
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(file_error(parent))?;
    let part = Part::new(parent);
    let go_on = || !ctx.cancel().is_cancelled();
    // By the name at the top of its path.
    let top_is = |names: &[&str], path: &str| {
        let top = path.split('/').next().unwrap_or(path);
        names.iter().any(|n| top.eq_ignore_ascii_case(n))
    };
    let leave_out = |path: &str| top_is(&OURS, path) || top_is(&ITS_OWN, path);
    let left_out = match side {
        Side::Server => {
            claim.assemble(launcher.store())?;
            let left_out = claim.copy_game(&part.0, leave_out, go_on)?;
            left_out.into_iter().filter(|path| !top_is(&ITS_OWN, path)).collect()
        }
        Side::Client => {
            fs::create_dir(&part.0).map_err(file_error(&part.0))?;
            let mut left_out = place_lock(launcher.store(), &lock, &part.0, leave_out, go_on)?;
            if options.config {
                // Each side's file at a path, if its pack has one there.
                let pack = |lock: &Lock, path: &str| {
                    let files = lock.pack.iter().flat_map(|p| &p.files);
                    files.into_iter().find(|f| f.path.as_str() == path).map(|f| f.hash)
                };
                let otherwise = |path: &str| pack(&installed, path) != pack(&lock, path);
                left_out.extend(claim.copy_folder(CONFIG, &part.0, otherwise, go_on)?);
            }
            left_out
        }
    };

    let of = server.files.len();
    ctx.send(EventKind::Progress { done: 0, of });
    for (done, (from, inside)) in server.files.iter().enumerate() {
        if !go_on() {
            return Err(ExportError::Cancelled);
        }
        let mut path = part.0.clone();
        path.extend(inside.split('/'));
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).map_err(file_error(folder))?;
        }
        // A reflink where the file system has them.
        fs::copy(from, &path).map_err(file_error(from))?;
        ctx.send(EventKind::Progress { done: done + 1, of });
    }
    let sh = part.0.join("start.sh");
    fs::write(&sh, start_sh).map_err(file_error(&sh))?;
    executable(&sh)?;
    let bat = part.0.join("start.bat");
    fs::write(&bat, start_bat).map_err(file_error(&bat))?;
    if options.accept_eula {
        let path = part.0.join("eula.txt");
        fs::write(&path, eula("when this server was exported")).map_err(file_error(&path))?;
    }
    if !go_on() {
        return Err(ExportError::Cancelled);
    }
    part.finish(to)?;
    Ok(Exported { folder: to.to_owned(), lock, java: server.java, left_out })
}

/// The client's spec, made a server's that stays on the versions the client
/// has installed, and resolved: what of those runs on servers, and what runs
/// only there, which the client doesn't have, at the newest version that
/// fits. Its files are downloaded.
fn for_server(
    launcher: &Launcher,
    spec: &Spec,
    lock: &Lock,
    ctx: &JobCtx,
) -> Result<(Spec, Lock), ExportError> {
    let mut server = spec.clone();
    server.account = None;
    server.resource_packs.clear();
    server.shader_packs.clear();
    server.game.side = Side::Server;
    server.game.policy = GamePolicy::Exact;
    server.game.version = Some(lock.game.version.clone());
    server.loader = lock.loader.as_ref().map(|l| LoaderSpec {
        kind: l.kind,
        policy: LoaderPolicy::Exact,
        version: Some(l.version.clone()),
    });
    server.pack = match (server.pack.take(), &lock.pack) {
        (Some(pack), Some(locked)) if pack.key == locked.key => Some(PackSpec {
            policy: PackPolicy::EXACT,
            version: Some(locked.version_id.clone()),
            ..pack
        }),
        _ => None,
    };
    // As installed: what was added since isn't.
    let locked = |m: &sunset_types::ModSpec| {
        lock.mods.iter().find(|l| l.group == Group::User && l.key == m.key)
    };
    server.mods.retain(|m| locked(m).is_some());
    for m in &mut server.mods {
        if let Some(id) = locked(m).and_then(|l| l.version_id.clone()) {
            m.policy = VersionPolicy::Exact;
            m.version = Some(id);
        }
    }

    ctx.send(EventKind::Step(Step::Fetching));
    let (sources, store) = (launcher.sources(), launcher.store());
    let mut known = Known::fetch(sources, store, &server, Some(lock), ctx.cancel())?;
    ctx.send(EventKind::Step(Step::Resolving));
    let mut given = HashSet::new();
    let resolved = loop {
        match resolve(&server, None, &known) {
            Plan::NeedsFiles(files) => {
                update::give(launcher, &mut known, &server, &files, &mut given, ctx)?;
            }
            Plan::Change(change) => break change.lock,
            Plan::Blocked(why) => return Err(ExportError::Blocked(why)),
            Plan::UpToDate { .. } => unreachable!("there is no lock to be up to date with"),
        }
    };
    update::download(launcher, &known, &update::files(&resolved), ctx)?;
    Ok((server, resolved))
}

/// Whether `path`, which isn't there, would be in `folder`: its nearest folder
/// that is there, as it really is.
fn inside(path: &Path, folder: &Path) -> bool {
    let Ok(folder) = folder.canonicalize() else { return false };
    let there = path.ancestors().skip(1).find_map(|above| match above.as_os_str().is_empty() {
        true => Path::new(".").canonicalize().ok(),
        false => above.canonicalize().ok(),
    });
    there.is_some_and(|there| there.starts_with(folder))
}

/// What the server is, for the start scripts.
fn about(lock: &Lock) -> String {
    let game = format!("Minecraft {} server", lock.game.version);
    match &lock.loader {
        None => game,
        Some(loader) => {
            let kind = match loader.kind {
                Loader::Fabric => "Fabric Loader",
                Loader::NeoForge => "NeoForge",
            };
            format!("{game} with {kind} {}", loader.version)
        }
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<(), ExportError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(file_error(path))
}

#[cfg(not(unix))]
fn executable(_: &Path) -> Result<(), ExportError> {
    Ok(())
}

/// The folder while it's made, beside where it goes. It's removed unless it
/// gets there.
struct Part(PathBuf, bool);

impl Part {
    fn new(parent: &Path) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
        let name = format!(".sunset-{}-{now:x}-{count}.part", std::process::id());
        Self(parent.join(name), false)
    }

    fn finish(mut self, to: &Path) -> Result<(), ExportError> {
        // Not over a folder made meanwhile, empty or not.
        if fs::symlink_metadata(to).is_ok() {
            return Err(ExportError::Exists(to.to_owned()));
        }
        fs::rename(&self.0, to).map_err(file_error(to))?;
        self.1 = true;
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
