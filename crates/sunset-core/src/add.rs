// SPDX-License-Identifier: GPL-2.0-or-later
//! Adding mods, resource packs and shader packs to an instance's
//! `instance.toml`. The next update installs them.

use sunset_instance::Claim;
use sunset_modrinth::{Kind, Project};
use sunset_types::{ModKey, ModSpec, Spec};

use crate::Launcher;
use crate::jobs::{EventKind, JobCtx, Step};

/// What can be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Mod,
    ResourcePack,
    ShaderPack,
}

/// A project that was added, or was there already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub key: ModKey,
    pub title: String,
    pub content: Content,
    /// It was in `instance.toml` before, and nothing changed for it.
    pub already: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("Modrinth has no project {0}")]
    NotFound(String),
    #[error("{title} isn't a mod, resource pack or shader pack")]
    Unsupported { title: String },
    #[error("{0} can't be added yet")]
    NotYet(&'static str),
    #[error(
        "{title} is a mod, and the instance runs vanilla: give it a [loader] in its instance.toml first"
    )]
    NoLoader { title: String },
    #[error("adding was cancelled")]
    Cancelled,
}

/// Looks every one of `wanted` up first, so that if any can't be added, nothing
/// is. Each is a Modrinth project's slug or id, `modrinth:<id>`, or the
/// project's page on modrinth.com.
pub(crate) fn add(
    launcher: &Launcher,
    claim: &Claim,
    wanted: &[String],
    ctx: &JobCtx,
) -> Result<Vec<Added>, AddError> {
    ctx.send(EventKind::Step(Step::Fetching));
    let spec = claim.spec()?;
    let mut found = Vec::new();
    for (done, query) in wanted.iter().enumerate() {
        if ctx.cancel().is_cancelled() {
            return Err(AddError::Cancelled);
        }
        let project = find(launcher, query)?;
        let content = content(&project, &spec)?;
        // The same one, asked for twice, is added once.
        if !found.iter().any(|(p, _): &(Project, _)| p.key == project.key) {
            found.push((project, content));
        }
        ctx.send(EventKind::Progress { done: done + 1, of: wanted.len() });
    }
    let mut added = Vec::new();
    claim.edit(|spec| {
        for (project, content) in found {
            let already = has(spec, &project.key);
            if !already {
                list(spec, content).push(ModSpec::new(project.key.clone()));
            }
            added.push(Added { key: project.key, title: project.title, content, already });
        }
    })?;
    Ok(added)
}

fn find(launcher: &Launcher, query: &str) -> Result<Project, AddError> {
    let id = project_id(query)?;
    let project = launcher.sources().project(id)?;
    project.ok_or_else(|| AddError::NotFound(query.to_owned()))
}

/// What Modrinth is asked for.
fn project_id(query: &str) -> Result<&str, AddError> {
    let query = query.trim();
    if let Ok(key) = query.parse::<ModKey>() {
        return match key {
            ModKey::Modrinth(_) => Ok(&query["modrinth:".len()..]),
            ModKey::CurseForge(_) => Err(AddError::NotYet("CurseForge's projects")),
            ModKey::Local(_) => Err(AddError::NotYet("a local file")),
        };
    }
    let page = ["https://", "http://", ""]
        .iter()
        .filter_map(|scheme| query.strip_prefix(scheme))
        .find_map(|rest| {
            rest.strip_prefix("modrinth.com/").or(rest.strip_prefix("www.modrinth.com/"))
        });
    match page {
        // modrinth.com/<kind>/<slug>, maybe with more after it.
        Some(path) => path
            .split('/')
            .nth(1)
            .filter(|slug| !slug.is_empty())
            .ok_or_else(|| AddError::NotFound(query.to_owned())),
        None => Ok(query),
    }
}

fn content(project: &Project, spec: &Spec) -> Result<Content, AddError> {
    let title = || project.title.clone();
    match project.kind {
        Kind::Mod if spec.loader.is_none() => Err(AddError::NoLoader { title: title() }),
        Kind::Mod => Ok(Content::Mod),
        Kind::ResourcePack => Ok(Content::ResourcePack),
        Kind::ShaderPack => Ok(Content::ShaderPack),
        Kind::Modpack => Err(AddError::NotYet("a modpack")),
        Kind::Other => Err(AddError::Unsupported { title: title() }),
    }
}

fn has(spec: &Spec, key: &ModKey) -> bool {
    let pack = spec.pack.as_ref().is_some_and(|pack| pack.key == *key);
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    pack || lists.iter().any(|list| list.iter().any(|m| m.key == *key))
}

fn list(spec: &mut Spec, content: Content) -> &mut Vec<ModSpec> {
    match content {
        Content::Mod => &mut spec.mods,
        Content::ResourcePack => &mut spec.resource_packs,
        Content::ShaderPack => &mut spec.shader_packs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(query: &str) -> Option<&str> {
        project_id(query).ok()
    }

    #[test]
    fn projects_are_found_in_several_ways() {
        assert_eq!(id("sodium"), Some("sodium"));
        assert_eq!(id("modrinth:AANobbMI"), Some("AANobbMI"));
        assert_eq!(id("https://modrinth.com/mod/sodium"), Some("sodium"));
        assert_eq!(
            id("modrinth.com/shader/complementary-reimagined/versions"),
            Some("complementary-reimagined")
        );
        assert_eq!(
            id("https://www.modrinth.com/resourcepack/fresh-animations"),
            Some("fresh-animations")
        );
        assert_eq!(id("https://modrinth.com/mod/"), None);
        assert!(matches!(project_id("curseforge:394468"), Err(AddError::NotYet(_))));
    }
}
