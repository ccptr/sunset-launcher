// SPDX-License-Identifier: GPL-2.0-or-later
//! Marking mods, and the pack, as droppable or required in an instance's
//! `instance.toml`, over the guess made from their metadata. A required one
//! keeps a "track latest" instance from moving to a version it doesn't run on.

use std::path::PathBuf;

use sunset_instance::Claim;
use sunset_types::{Droppable, Group, ModKey};

use crate::AddError;
use crate::add::{self, Content};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::remove::{here, listed, locked, name};

/// Something marked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub key: ModKey,
    /// Its file's name if it's installed, else its title if it was looked up,
    /// else its key.
    pub name: String,
    /// A mod, or the pack.
    pub content: Content,
    pub was: Droppable,
    pub now: Droppable,
}

#[derive(Debug, thiserror::Error)]
pub enum MarkError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error(
        "`{0}` isn't a kind of project: it's mod (m), modpack (mp), resourcepack (rp) or \
         shaderpack (sp)"
    )]
    UnknownKind(String),
    #[error(
        "CurseForge needs an API key to look {query} up, and this build has none: give one as \
         `api-key` under `[curseforge]` in {}",
        .settings.display()
    )]
    NoKey { query: String, settings: PathBuf },
    #[error("{0} isn't in the instance")]
    NotThere(String),
    #[error("{0} comes with the modpack: the modpack as a whole can be marked")]
    InPack(String),
    /// Installed, but not added: a dependency, or one that the next update
    /// takes out.
    #[error(
        "{0} wasn't added, so it can't be marked: another mod needs it, and is droppable when \
         every mod that needs it is"
    )]
    Dependency(String),
    /// Resource and shader packs don't touch worlds, so they're left out
    /// whenever they don't fit.
    #[error("{0} is a resource or shader pack, which can always be left out")]
    NotAMod(String),
    #[error("it was cancelled")]
    Cancelled,
}

/// Marks each of `wanted`, found as [`remove`](crate::remove) finds it, as
/// `droppable`. If any can't be, none are.
pub(crate) fn mark(
    launcher: &crate::Launcher,
    claim: &Claim,
    wanted: &[String],
    droppable: Droppable,
    ctx: &JobCtx,
) -> Result<Vec<Marked>, MarkError> {
    let spec = claim.spec()?;
    let lock = claim.lock()?;
    let mut found: Vec<(ModKey, String)> = Vec::new();
    for query in wanted {
        if ctx.cancel().is_cancelled() {
            return Err(MarkError::Cancelled);
        }
        let (key, name) = match here(&spec, lock.as_ref(), query) {
            Some(key) => {
                let name = name(&spec, lock.as_ref(), &key).unwrap_or_else(|| key.to_string());
                (key, name)
            }
            None => {
                ctx.send(EventKind::Step(Step::Fetching));
                let project = add::find(launcher, query).map_err(|e| lookup_error(e, query))?;
                let name = name(&spec, lock.as_ref(), &project.key).unwrap_or(project.title);
                (project.key, name)
            }
        };
        let content = [&spec.resource_packs, &spec.shader_packs].into_iter().flatten();
        if content.into_iter().any(|m| m.key == key) {
            return Err(MarkError::NotAMod(name));
        }
        if !listed(&spec, &key) {
            return Err(match locked(lock.as_ref(), &key) {
                Some((Group::Pack, _)) => MarkError::InPack(name),
                Some((Group::User, _)) => MarkError::Dependency(name),
                None => MarkError::NotThere(name),
            });
        }
        if !found.iter().any(|(k, _)| *k == key) {
            found.push((key, name));
        }
    }

    let mut marked = Vec::new();
    claim.edit(|spec| {
        for (key, name) in found {
            if let Some(pack) = spec.pack.as_mut().filter(|p| p.key == key) {
                let was = std::mem::replace(&mut pack.droppable, droppable);
                let content = Content::Pack;
                marked.push(Marked { key, name, content, was, now: droppable });
                continue;
            }
            for m in spec.mods.iter_mut().filter(|m| m.key == key) {
                let was = std::mem::replace(&mut m.droppable, droppable);
                let (key, name) = (key.clone(), name.clone());
                marked.push(Marked { key, name, content: Content::Mod, was, now: droppable });
            }
        }
    })?;
    Ok(marked)
}

fn lookup_error(error: AddError, query: &str) -> MarkError {
    match error {
        AddError::NotFound(_) => MarkError::NotThere(query.to_owned()),
        AddError::UnknownKind(kind) => MarkError::UnknownKind(kind),
        AddError::NoKey(settings) => MarkError::NoKey { query: query.to_owned(), settings },
        AddError::Net(e) => MarkError::Net(e),
        AddError::Instance(e) => MarkError::Instance(e),
        // `find` only looks up; a local file is found in the instance or not
        // at all.
        _ => MarkError::NotThere(query.to_owned()),
    }
}
