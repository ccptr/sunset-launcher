// SPDX-License-Identifier: GPL-2.0-or-later
//! Taking mods, resource packs, shader packs and the pack out of an instance's
//! `instance.toml`. The next update takes their files out.

use std::path::PathBuf;

use sunset_instance::Claim;
use sunset_types::{Group, Lock, ModKey, Spec};

use crate::add::{self, Content};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::{AddError, Launcher, Removed, pack_edit};

/// Something that was taken out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken {
    pub key: ModKey,
    /// Its file's name if it's installed, else its title if it was looked up,
    /// else its key.
    pub name: String,
    pub content: Content,
    /// The pack's: what happened to the game version that followed it.
    pub pack: Option<Removed>,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("there is no project {0}")]
    NotFound(String),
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
    #[error("{0} comes with the modpack, which decides what it has")]
    InPack(String),
    /// Installed, but not added: a dependency, or one that the next update
    /// takes out.
    #[error(
        "{0} wasn't added, so it can't be removed: another mod needs it, or it goes with the \
         next update"
    )]
    Dependency(String),
    #[error("removing was cancelled")]
    Cancelled,
}

/// Finds each of `wanted` in the instance first, so that if any can't be taken
/// out, nothing is. Each is what [`add`](crate::Launcher::add) takes, or one's
/// key, the name of its installed file, or its mod id. What can be found in the
/// instance itself isn't looked up.
pub(crate) fn remove(
    launcher: &Launcher,
    claim: &Claim,
    wanted: &[String],
    ctx: &JobCtx,
) -> Result<Vec<Taken>, RemoveError> {
    let spec = claim.spec()?;
    let lock = claim.lock()?;
    let mut found: Vec<(ModKey, String)> = Vec::new();
    for query in wanted {
        if ctx.cancel().is_cancelled() {
            return Err(RemoveError::Cancelled);
        }
        let key = match here(&spec, lock.as_ref(), query) {
            Some(key) => key,
            None => {
                ctx.send(EventKind::Step(Step::Fetching));
                let project = add::find(launcher, query).map_err(|e| lookup_error(e, query))?;
                let title = project.title;
                if !listed(&spec, &project.key) {
                    let installed = locked(lock.as_ref(), &project.key);
                    return Err(match installed.map(|(group, _)| group) {
                        Some(Group::Pack) => RemoveError::InPack(title),
                        Some(Group::User) => RemoveError::Dependency(title),
                        None => RemoveError::NotThere(title),
                    });
                }
                let name = name(&spec, lock.as_ref(), &project.key).unwrap_or(title);
                if !found.iter().any(|(k, _)| *k == project.key) {
                    found.push((project.key, name));
                }
                continue;
            }
        };
        let name = name(&spec, lock.as_ref(), &key).unwrap_or_else(|| key.to_string());
        if !listed(&spec, &key) {
            return Err(match locked(lock.as_ref(), &key).map(|(group, _)| group) {
                Some(Group::Pack) => RemoveError::InPack(name),
                Some(Group::User) => RemoveError::Dependency(name),
                None => RemoveError::NotThere(query.clone()),
            });
        }
        if !found.iter().any(|(k, _)| *k == key) {
            found.push((key, name));
        }
    }

    let installed = lock.as_ref().map(|l| &l.game.version);
    let mut taken = Vec::new();
    claim.edit(|spec| {
        for (key, name) in found {
            if spec.pack.as_ref().is_some_and(|p| p.key == key) {
                let pack = pack_edit::take(spec, installed);
                taken.push(Taken { key, name, content: Content::Pack, pack });
                continue;
            }
            let lists = [
                (Content::Mod, &mut spec.mods),
                (Content::ResourcePack, &mut spec.resource_packs),
                (Content::ShaderPack, &mut spec.shader_packs),
            ];
            for (content, list) in lists {
                let before = list.len();
                list.retain(|m| m.key != key);
                if list.len() < before {
                    taken.push(Taken { key: key.clone(), name: name.clone(), content, pack: None });
                }
            }
        }
    })?;
    Ok(taken)
}

/// What `query` names in the instance, without asking any platform: a key it
/// has, a file's name, or a mod id.
pub(crate) fn here(spec: &Spec, lock: Option<&Lock>, query: &str) -> Option<ModKey> {
    let query = query.trim();
    if let Ok(key) = query.parse::<ModKey>()
        && (listed(spec, &key) || locked(lock, &key).is_some())
    {
        return Some(key);
    }
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    let mut local = lists.iter().flat_map(|list| list.iter());
    let local = local.find(|m| m.file_name.as_ref().is_some_and(|f| f.as_str() == query));
    if let Some(m) = local {
        return Some(m.key.clone());
    }
    let lock = lock?;
    let mods = lock.mods.iter().map(|m| (&m.key, m.file_name.as_ref(), m.mod_id.as_deref()));
    let content = lock.resource_packs.iter().chain(&lock.shader_packs);
    let content = content.map(|c| (&c.key, c.file_name.as_ref(), None));
    let all: Vec<_> = mods.chain(content).collect();
    // A file's name says which one it is; a mod id can be had by several, so
    // the one the user added is taken first.
    let by_file = all.iter().find(|(_, file, _)| file.is_some_and(|f| f.as_str() == query));
    let by_id = || {
        let with_id = all.iter().filter(|(_, _, id)| *id == Some(query));
        let mut with_id = with_id.map(|(key, ..)| *key).collect::<Vec<_>>();
        with_id.sort_by_key(|key| !listed(spec, key));
        with_id.first().copied()
    };
    by_file.map(|(key, ..)| *key).or_else(by_id).cloned()
}

/// Whether the user put it in `instance.toml`, the pack among them.
pub(crate) fn listed(spec: &Spec, key: &ModKey) -> bool {
    let pack = spec.pack.as_ref().is_some_and(|pack| pack.key == *key);
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    pack || lists.iter().any(|list| list.iter().any(|m| m.key == *key))
}

/// The group it's installed in, and its file's name, if the lock has it.
/// Resource and shader packs, and the pack, are the user's.
pub(crate) fn locked(lock: Option<&Lock>, key: &ModKey) -> Option<(Group, Option<String>)> {
    let lock = lock?;
    if let Some(m) = lock.mods.iter().find(|m| m.key == *key) {
        return Some((m.group, m.file_name.as_ref().map(|f| f.to_string())));
    }
    if lock.pack.as_ref().is_some_and(|p| p.key == *key) {
        return Some((Group::User, None));
    }
    let content = lock.resource_packs.iter().chain(&lock.shader_packs);
    let found = content.into_iter().find(|c| c.key == *key)?;
    Some((Group::User, found.file_name.as_ref().map(|f| f.to_string())))
}

/// What it's called in the instance: its file's name, if it's installed or a
/// local file.
pub(crate) fn name(spec: &Spec, lock: Option<&Lock>, key: &ModKey) -> Option<String> {
    let installed = locked(lock, key).and_then(|(_, file)| file);
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    let mut listed = lists.into_iter().flatten().filter(|m| m.key == *key);
    installed.or_else(|| listed.find_map(|m| Some(m.file_name.as_ref()?.to_string())))
}

fn lookup_error(error: AddError, query: &str) -> RemoveError {
    match error {
        AddError::NotFound(_) => RemoveError::NotThere(query.to_owned()),
        AddError::UnknownKind(kind) => RemoveError::UnknownKind(kind),
        AddError::NoKey(settings) => RemoveError::NoKey { query: query.to_owned(), settings },
        AddError::Net(e) => RemoveError::Net(e),
        AddError::Instance(e) => RemoveError::Instance(e),
        // `find` only looks up; a local file is found in the instance or not
        // at all.
        _ => RemoveError::NotThere(query.to_owned()),
    }
}
