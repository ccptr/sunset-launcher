// SPDX-License-Identifier: GPL-2.0-or-later
//! A standalone server: one that keeps its jars and start scripts in its own
//! folder, so that it runs with Java alone (ARCHITECTURE.md, Standalone
//! servers). The launcher keeps them as the lock has it: when the game or the
//! loader changes, they're replaced, and what the old jars left is removed.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sunset_instance::Claim;
use sunset_launch::{Check, Kept, ServerFolder};
use sunset_types::{FORMAT, GameVersionId, Loader, Lock, LockedLoader, Side, Spec};

use crate::Launcher;
use crate::jobs::JobCtx;
use crate::launch::{self, LaunchError};

/// What the jars in the folder are for, in the launcher's own folder for the
/// instance. Without it, nobody knows.
const RECORD: &str = "instance.standalone";

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    format: u32,
    game: GameVersionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loader: Option<LockedLoader>,
}

impl Record {
    fn of(lock: &Lock) -> Self {
        Self { format: FORMAT, game: lock.game.version.clone(), loader: lock.loader.clone() }
    }
}

pub(crate) fn is_standalone(spec: &Spec) -> bool {
    spec.game.side == Side::Server && spec.game.standalone
}

/// What the folder of a server with `lock` needs, downloaded into the data
/// folder if it isn't there.
pub(crate) fn server_folder(
    launcher: &Launcher,
    spec: &Spec,
    lock: &Lock,
    ctx: &JobCtx,
) -> Result<ServerFolder, LaunchError> {
    let files = launch::game_files(launcher, spec, lock)?;
    let java = launcher.settings().java(spec);
    launch::prepare(launcher, ctx, |c| files.server_folder(&java, c))
}

/// Brings the instance's folder to what `lock` has, getting what it needs
/// first.
pub(crate) fn keep(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    lock: &Lock,
    ctx: &JobCtx,
) -> Result<ServerFolder, LaunchError> {
    let server = server_folder(launcher, spec, lock, ctx)?;
    place(&server, lock, &claim.game(), claim.own(), Check::Quick)?;
    Ok(server)
}

/// Puts `server`, which is `lock`'s, into `folder`, whose launcher files are in
/// `own`, looking at what is there as `check` says. What wasn't as it should be.
pub(crate) fn place(
    server: &ServerFolder,
    lock: &Lock,
    folder: &Path,
    own: &Path,
    check: Check,
) -> Result<Kept, LaunchError> {
    let path = own.join(RECORD);
    let wanted = Record::of(lock);
    let there = fs::read_to_string(&path).ok().and_then(|text| toml::from_str(&text).ok());
    let fresh = there.as_ref() != Some(&wanted);
    let changes = check.changes();
    let file = |source| sunset_launch::LaunchError::File { path: path.clone(), source };
    if fresh && changes {
        // Until they're all there.
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(file(e).into()),
            _ => {}
        }
    }
    let kept = server.place(folder, &about(lock), fresh, check)?;
    if fresh && changes {
        let text = toml::to_string(&wanted).expect("a record can be written");
        fs::create_dir_all(own).map_err(file)?;
        fs::write(&path, text).map_err(file)?;
    }
    Ok(kept)
}

/// What the server is, for the start scripts.
pub(crate) fn about(lock: &Lock) -> String {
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
