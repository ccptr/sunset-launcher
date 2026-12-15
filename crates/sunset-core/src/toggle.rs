// SPDX-License-Identifier: GPL-2.0-or-later
//! Turning mods, resource packs and shader packs off and on again in an
//! instance's `instance.toml`: those the user added by `enabled`, the pack's own
//! mods by `[pack] disabled`. The next update does what it says.

use std::path::PathBuf;

use sunset_instance::Claim;
use sunset_types::{Group, Lock, LockedMod, ModKey, Spec};

use crate::AddError;
use crate::add::{self, Content};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::remove::{here, listed, locked, name};

/// Something turned off or on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toggled {
    pub key: ModKey,
    /// Its file's name if it's installed, else its title if it was looked up,
    /// else its key.
    pub name: String,
    pub content: Content,
    /// It's one of the pack's own mods.
    pub in_pack: bool,
    /// It was already so.
    pub already: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ToggleError {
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
    #[error("{0} is the modpack, which can't be turned off, only taken away")]
    IsPack(String),
    /// Installed, but not added: a dependency, or one that the next update
    /// takes out.
    #[error(
        "{0} wasn't added, so it can't be turned off or on: another mod needs it, or it goes \
         with the next update"
    )]
    Dependency(String),
    #[error("it was cancelled")]
    Cancelled,
}

/// Turns each of `wanted` on or off, found as [`remove`](crate::remove) finds
/// it. A mod goes by its mod id where that's known, so that every copy of it
/// the instance has is turned off or on: the user's and the pack's. If any
/// can't be, nothing is.
pub(crate) fn toggle(
    launcher: &crate::Launcher,
    claim: &Claim,
    wanted: &[String],
    on: bool,
    ctx: &JobCtx,
) -> Result<Vec<Toggled>, ToggleError> {
    let spec = claim.spec()?;
    let lock = claim.lock()?;
    let pack_mods = pack_mods(&spec, lock.as_ref());
    let mut found: Vec<(ModKey, String)> = Vec::new();
    for query in wanted {
        if ctx.cancel().is_cancelled() {
            return Err(ToggleError::Cancelled);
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
        if spec.pack.as_ref().is_some_and(|p| p.key == key) {
            return Err(ToggleError::IsPack(name));
        }
        let copies = copies(&spec, lock.as_ref(), &pack_mods, &key);
        if copies.is_empty() {
            return Err(match locked(lock.as_ref(), &key) {
                Some(_) => ToggleError::Dependency(name),
                None => ToggleError::NotThere(name),
            });
        }
        for key in copies {
            if !found.iter().any(|(k, _)| *k == key) {
                let name = self::name(&spec, lock.as_ref(), &key).unwrap_or_else(|| name.clone());
                found.push((key, name));
            }
        }
    }

    let mut toggled = Vec::new();
    claim.edit(|spec| {
        for (key, name) in found {
            let lists = [
                (Content::Mod, &mut spec.mods),
                (Content::ResourcePack, &mut spec.resource_packs),
                (Content::ShaderPack, &mut spec.shader_packs),
            ];
            for (content, list) in lists {
                for m in list.iter_mut().filter(|m| m.key == key) {
                    let (key, name) = (key.clone(), name.clone());
                    toggled.push(Toggled {
                        key,
                        name,
                        content,
                        in_pack: false,
                        already: m.enabled == on,
                    });
                    m.enabled = on;
                }
            }
            let Some(pack) = &mut spec.pack else { continue };
            let Some(locked) = pack_mods.iter().find(|m| m.key == key) else { continue };
            let text = key.to_string();
            let names_it = |d: &String| *d == text || Some(d) == locked.mod_id.as_ref();
            let was_on = !pack.disabled.iter().any(names_it);
            match on {
                true => pack.disabled.retain(|d| !names_it(d)),
                false if was_on => {
                    pack.disabled.push(text.clone());
                    pack.enabled.retain(|e| *e != text);
                }
                false => {}
            }
            let already = was_on == on;
            toggled.push(Toggled { key, name, content: Content::Mod, in_pack: true, already });
        }
    })?;
    Ok(toggled)
}

/// The installed pack's own mods, while it's still the pack `instance.toml`
/// names.
fn pack_mods(spec: &Spec, lock: Option<&Lock>) -> Vec<LockedMod> {
    let Some(lock) = lock else { return Vec::new() };
    let same = |pack: &ModKey| spec.pack.as_ref().is_some_and(|p| p.key == *pack);
    if !lock.pack.as_ref().is_some_and(|p| same(&p.key)) {
        return Vec::new();
    }
    lock.mods.iter().filter(|m| m.group == Group::Pack).cloned().collect()
}

/// What can be turned off or on of `key`: itself, and the mods with its mod id,
/// among those the user added and the pack's own.
fn copies(spec: &Spec, lock: Option<&Lock>, pack_mods: &[LockedMod], key: &ModKey) -> Vec<ModKey> {
    let mod_id = lock.and_then(|l| l.mods.iter().find(|m| m.key == *key)?.mod_id.clone());
    let same =
        |k: &ModKey, id: Option<&String>| *k == *key || (mod_id.is_some() && id == mod_id.as_ref());
    let users = lock.into_iter().flat_map(|l| &l.mods).filter(|m| m.group == Group::User);
    let users = users.filter(|m| same(&m.key, m.mod_id.as_ref()) && user_listed(spec, &m.key));
    let mut keys: Vec<ModKey> = users.map(|m| m.key.clone()).collect();
    if user_listed(spec, key) && !keys.contains(key) {
        keys.insert(0, key.clone());
    }
    for m in pack_mods.iter().filter(|m| same(&m.key, m.mod_id.as_ref())) {
        if !keys.contains(&m.key) {
            keys.push(m.key.clone());
        }
    }
    keys
}

/// Whether the user added it, not counting the pack.
fn user_listed(spec: &Spec, key: &ModKey) -> bool {
    listed(spec, key) && spec.pack.as_ref().is_none_or(|p| p.key != *key)
}

fn lookup_error(error: AddError, query: &str) -> ToggleError {
    match error {
        AddError::NotFound(_) => ToggleError::NotThere(query.to_owned()),
        AddError::UnknownKind(kind) => ToggleError::UnknownKind(kind),
        AddError::NoKey(settings) => ToggleError::NoKey { query: query.to_owned(), settings },
        AddError::Net(e) => ToggleError::Net(e),
        AddError::Instance(e) => ToggleError::Instance(e),
        // `find` only looks up; a local file is found in the instance or not
        // at all.
        _ => ToggleError::NotThere(query.to_owned()),
    }
}
