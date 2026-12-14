// SPDX-License-Identifier: GPL-2.0-or-later
//! Playing an instance: signing in, updating as `at-launch` says, assembling
//! `mods/`, preparing the game's files and Java, and running it until it ends
//! (ARCHITECTURE.md, Launching). A server is run the same way, in the
//! foreground, without signing in.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use sunset_auth::{Accounts, AuthError, Services};
use sunset_instance::Claim;
use sunset_launch::{
    Check, GameFiles, Java, JavaRuntime, LaunchCtx, LaunchEvent, Line, Runtime, Session,
};
use sunset_loader::LoaderError;
use sunset_mojang::{Folder, Platform};
use sunset_net::Event as NetEvent;
use sunset_types::{AtLaunch, GameVersionId, Loader, Lock, LockedLoader, Side, Spec};

use crate::jobs::{EventKind, JobCtx, Step};
use crate::standalone;
use crate::update::{self, Outcome, Planned, UpdateError, Updated};
use crate::{Launcher, Question};

/// How often Prism Launcher's file is read while its sign-in has expired.
const PRISM_EVERY: Duration = Duration::from_secs(2);
/// How often a running game is looked at, for whether it has ended or the job
/// is cancelled.
const LOOK: Duration = Duration::from_millis(100);
/// How long a server that was sent `stop` has to save its world, before it's
/// ended anyway. The same as systemd gives a service.
const STOPPING: Duration = Duration::from_secs(90);

/// When a launch makes the update it finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenToUpdate {
    /// Make it, then launch.
    Before,
    /// Launch now, download while the game runs, and back up and commit once it
    /// has ended.
    After,
    /// Launch as it is, and leave it for another time.
    Skip,
}

/// What front ends can choose for one launch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    /// Instead of the `at-launch` setting, which asks if it's `ask`.
    pub update: Option<WhenToUpdate>,
    pub player: Player,
}

/// Who plays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Player {
    /// The account the instance names, or else the default one.
    #[default]
    Chosen,
    /// This account, by its id.
    Account(String),
    /// Nobody: a placeholder, with which no server can be joined. Debug builds
    /// only (ARCHITECTURE.md, Offline).
    #[cfg(debug_assertions)]
    Placeholder,
}

/// A game that was played.
#[derive(Debug)]
pub struct Played {
    /// What updating at launch did; `None` if it wasn't to update. An error
    /// doesn't keep the game from starting as the instance was.
    pub update: Option<Result<Updated, UpdateError>>,
    /// Whether Mojang accepted the session. If not, it couldn't be reached, and
    /// servers can't be joined. `None` for a server, which signs in to nothing.
    pub online: Option<bool>,
    /// What the game printed.
    pub log: PathBuf,
    pub status: ExitStatus,
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("there is no account to play with: add one first")]
    NoAccount,
    #[error("a server plays with no account")]
    ServerAccount,
    #[error(
        "the instance isn't installed yet{}",
        .0.as_ref().map(|e| format!(", and can't be now: {e}")).unwrap_or_default()
    )]
    NotInstalled(Option<UpdateError>),
    #[error("Mojang doesn't list Minecraft {0}")]
    NoVersion(GameVersionId),
    #[error("Fabric has no loader {loader} for Minecraft {game}")]
    NoProfile { game: GameVersionId, loader: String },
    /// Offline, with nothing kept from the last time.
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error(transparent)]
    Loader(#[from] LoaderError),
    #[error("Minecraft can't be played on this kind of computer")]
    Platform,
    #[error("{0} can't be launched yet")]
    NotYet(&'static str),
    #[error(transparent)]
    Prepare(#[from] sunset_launch::LaunchError),
    #[error("the game can't be waited for: {0}")]
    Wait(io::Error),
    #[error("a question went unanswered, so the game didn't start")]
    Unanswered,
    #[error("the launch was cancelled")]
    Cancelled,
}

pub(crate) fn launch(
    launcher: &Launcher,
    claim: &Claim,
    options: &LaunchOptions,
    ctx: &JobCtx,
) -> Result<Played, LaunchError> {
    let spec = claim.spec()?;
    // First, since the sign-in may have to be renewed, which is better found out
    // before a long update.
    let (session, online) = match (spec.game.side, &options.player) {
        (Side::Server, Player::Account(_)) => return Err(LaunchError::ServerAccount),
        (Side::Server, _) => (None, None),
        (Side::Client, player) => {
            let (session, online) = sign_in(launcher, &spec, player, ctx)?;
            (Some(session), Some(online))
        }
    };

    let installed = claim.lock()?.is_some();
    let mut update = None;
    let mut after = None;
    let when = match installed {
        true => options.update.or(match launcher.settings().at_launch(&spec) {
            AtLaunch::Ask => None,
            AtLaunch::Before => Some(WhenToUpdate::Before),
            AtLaunch::After => Some(WhenToUpdate::After),
        }),
        // There is nothing to launch yet.
        false => Some(WhenToUpdate::Before),
    };
    if when != Some(WhenToUpdate::Skip) {
        match update::plan(launcher, claim, ctx) {
            Err(UpdateError::Cancelled) => return Err(LaunchError::Cancelled),
            Err(e) if !installed => return Err(LaunchError::NotInstalled(Some(e))),
            Err(e) => update = Some(Err(e)),
            Ok(Planned::Done(done)) => update = Some(Ok(done)),
            Ok(Planned::Pending(pending)) => {
                let when = match when {
                    Some(when) => when,
                    None => {
                        let change = (*pending.change).clone();
                        let answer = ctx.ask(change, Question::Update);
                        answered(ctx, answer)?
                    }
                };
                match when {
                    WhenToUpdate::Before => {
                        let made = pending.download(launcher, ctx);
                        let made = made.and_then(|()| pending.finish(launcher, claim, ctx));
                        update = match made {
                            Err(UpdateError::Cancelled) => return Err(LaunchError::Cancelled),
                            Err(e) if !installed => {
                                return Err(LaunchError::NotInstalled(Some(e)));
                            }
                            made => Some(made),
                        };
                    }
                    WhenToUpdate::After => after = Some(pending),
                    WhenToUpdate::Skip => {}
                }
            }
        }
    }
    if let Some(Ok(Updated { outcome: Outcome::Unanswered, .. })) = &update {
        return Err(LaunchError::Unanswered);
    }
    let lock = claim.lock()?.ok_or(LaunchError::NotInstalled(None))?;

    ctx.send(EventKind::Step(Step::Assembling));
    claim.assemble(launcher.store())?;
    ctx.send(EventKind::Step(Step::Preparing));
    let prepared = match standalone::is_standalone(&spec) {
        // Its own jars, as its scripts run them, once they're as the lock has it.
        true => {
            let server = standalone::keep(launcher, claim, &spec, &lock, ctx)?;
            let java = java(launcher, &spec)?;
            let platform = Platform::current().ok_or(LaunchError::Platform)?;
            let folder = claim.game();
            prepare(launcher, ctx, |c| server.prepared(&java, &platform, &folder, c))?
        }
        false => {
            let runtime = runtime(launcher, claim, &spec, &lock)?;
            prepare(launcher, ctx, |launch_ctx| runtime.prepare(launch_ctx))?
        }
    };

    let log = log_path(&claim.own().join("logs"));
    let send = ctx.sender();
    let on_line = move |line: &Line| send(EventKind::Line(line.clone()));
    let mut game = prepared.command(session.as_ref()).spawn(&log, on_line)?;
    let console = game.console();
    ctx.send(EventKind::Running { pid: game.id(), log: log.clone(), console: console.clone() });
    let downloaded = after.as_ref().map(|pending| pending.download(launcher, ctx));

    // Since when a server has been stopping.
    let mut stopping: Option<Instant> = None;
    let mut killed = false;
    loop {
        if game.try_wait().map_err(LaunchError::Wait)?.is_some() {
            break;
        }
        if ctx.cancel().is_cancelled() && !killed {
            match (stopping, &console) {
                // It saves its world first.
                (None, Some(console)) if console.send("stop").is_ok() => {
                    stopping = Some(Instant::now());
                }
                (Some(since), _) if since.elapsed() < STOPPING => {}
                _ => {
                    // It may have ended in between.
                    let _ = game.kill();
                    killed = true;
                }
            }
        }
        thread::sleep(LOOK);
    }
    let status = game.wait().map_err(LaunchError::Wait)?;
    ctx.send(EventKind::Exited(status));

    if let (Some(pending), Some(downloaded)) = (after, downloaded) {
        update = Some(downloaded.and_then(|()| pending.finish(launcher, claim, ctx)));
    }
    Ok(Played { update, online, log, status })
}

/// A session, and whether Mojang accepted it.
fn sign_in(
    launcher: &Launcher,
    spec: &Spec,
    player: &Player,
    ctx: &JobCtx,
) -> Result<(Session, bool), LaunchError> {
    let chosen = match player {
        Player::Chosen => spec.account.clone(),
        Player::Account(id) => Some(id.clone()),
        #[cfg(debug_assertions)]
        Player::Placeholder => return Ok((Session::placeholder(), false)),
    };
    ctx.send(EventKind::Step(Step::SigningIn));
    let mut accounts = Accounts::load(&launcher.dirs().accounts())?;
    let id = match chosen {
        Some(id) => id,
        None => accounts.default().ok_or(LaunchError::NoAccount)?.id.clone(),
    };
    let services = Services::new(launcher.net().clone());
    loop {
        match accounts.login(&services, &id) {
            Ok(login) => return Ok((login.session, login.online)),
            Err(AuthError::Expired { name }) => {
                ctx.send(EventKind::Expired { name });
                match accounts.wait_for_prism(&id, ctx.cancel(), PRISM_EVERY) {
                    Ok(()) => ctx.send(EventKind::Step(Step::SigningIn)),
                    Err(AuthError::Cancelled) => return Err(LaunchError::Cancelled),
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// How the game is run: by what the lock says, not the spec, which may have
/// changed since.
fn runtime(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    lock: &Lock,
) -> Result<JavaRuntime, LaunchError> {
    let files = game_files(launcher, spec, lock)?;
    let options = launcher.settings().java(spec);
    Ok(JavaRuntime {
        files,
        java: java(launcher, spec)?,
        options,
        game_dir: claim.game(),
        natives: claim.own().join("natives"),
    })
}

/// Which Java runs the game: the user's, or else the one Mojang provides.
pub(crate) fn java(launcher: &Launcher, spec: &Spec) -> Result<Java, LaunchError> {
    Ok(match launcher.settings().java(spec).path {
        Some(path) => Java::Own(path.into()),
        None => {
            let folder = launcher.dirs().data.join("runtimes/java");
            Java::Mojang { folder, index: launcher.sources().java()? }
        }
    })
}

/// What the version the lock has consists of, apart from Java.
pub(crate) fn game_files(
    launcher: &Launcher,
    spec: &Spec,
    lock: &Lock,
) -> Result<GameFiles, LaunchError> {
    if spec.game.runtime != "java" {
        return Err(LaunchError::NotYet("a game that doesn't run on Java"));
    }
    let platform = Platform::current().ok_or(LaunchError::Platform)?;
    let sources = launcher.sources();
    let game = &lock.game.version;
    let entry = sources.game(game)?.ok_or_else(|| LaunchError::NoVersion(game.clone()))?;
    let profile = match &lock.loader {
        None => None,
        Some(LockedLoader { kind: Loader::Fabric, version }) => {
            let profile = sources.fabric_profile(game, version, spec.game.side)?;
            let none = || LaunchError::NoProfile { game: game.clone(), loader: version.clone() };
            Some(profile.ok_or_else(none)?)
        }
        Some(LockedLoader { kind: Loader::NeoForge, .. }) => {
            return Err(LaunchError::NotYet("NeoForge"));
        }
    };
    Ok(GameFiles {
        folder: Folder::new(launcher.dirs().data.join("mojang")),
        platform,
        side: spec.game.side,
        entry,
        profile,
    })
}

/// Does `work`, which puts the game's files on disk, telling the job's
/// follower what is downloaded.
pub(crate) fn prepare<T>(
    launcher: &Launcher,
    ctx: &JobCtx,
    work: impl FnOnce(&mut LaunchCtx) -> Result<T, sunset_launch::LaunchError>,
) -> Result<T, LaunchError> {
    prepare_checking(launcher, ctx, Check::Quick, &mut |_| {}, work)
}

/// As [`prepare`], looking at files as `check` says. What it finds that isn't
/// as it should be goes to `found`.
pub(crate) fn prepare_checking<T>(
    launcher: &Launcher,
    ctx: &JobCtx,
    check: Check,
    found: &mut dyn FnMut(LaunchEvent),
    work: impl FnOnce(&mut LaunchCtx) -> Result<T, sunset_launch::LaunchError>,
) -> Result<T, LaunchError> {
    let (mut done, mut of) = (0, 0);
    let mut on_event = |event| match event {
        LaunchEvent::Downloading { files, .. } => {
            (done, of) = (0, files);
            ctx.send(EventKind::Step(Step::Downloading));
            ctx.send(EventKind::Progress { done, of });
        }
        LaunchEvent::Download(NetEvent::Finished { .. }) => {
            done += 1;
            ctx.send(EventKind::Progress { done, of });
        }
        LaunchEvent::Download(_) => {}
        LaunchEvent::Checking { done, of, .. } => {
            if done == 0 {
                ctx.send(EventKind::Step(Step::Checking));
            }
            // Not each of thousands.
            if done == 0 || done == of || done % CHECKING_EVERY == 0 {
                ctx.send(EventKind::Progress { done, of });
            }
        }
        found_one @ (LaunchEvent::Damaged { .. }
        | LaunchEvent::Missing { .. }
        | LaunchEvent::Unreplaced { .. }) => found(found_one),
    };
    let (net, cancel) = (launcher.net(), ctx.cancel());
    let mut launch_ctx = LaunchCtx { net, cancel, on_event: &mut on_event, check };
    match work(&mut launch_ctx) {
        Err(_) if ctx.cancel().is_cancelled() => Err(LaunchError::Cancelled),
        prepared => Ok(prepared?),
    }
}

/// How many files are read between reports of how many are.
pub(crate) const CHECKING_EVERY: usize = 64;

/// A new file in `logs/`, named by when it starts, in UTC.
fn log_path(logs: &Path) -> PathBuf {
    let name = Timestamp::now().strftime("%Y-%m-%dT%H-%M-%SZ").to_string();
    // Only this job can be launching the instance, so what isn't there now
    // won't be until it starts.
    (1..)
        .map(|n| match n {
            1 => logs.join(format!("{name}.log")),
            n => logs.join(format!("{name}-{n}.log")),
        })
        .find(|path| !path.exists())
        .expect("there is always a name that isn't taken")
}

/// The answer, if there was one. Without one, the job was cancelled or nobody
/// answered.
fn answered<A>(ctx: &JobCtx, answer: Option<A>) -> Result<A, LaunchError> {
    match (answer, ctx.cancel().is_cancelled()) {
        (_, true) => Err(LaunchError::Cancelled),
        (Some(answer), false) => Ok(answer),
        (None, false) => Err(LaunchError::Unanswered),
    }
}
