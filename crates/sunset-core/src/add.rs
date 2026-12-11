// SPDX-License-Identifier: GPL-2.0-or-later
//! Adding mods, resource packs, shader packs and a pack to an instance's
//! `instance.toml`, and making instances. The next update installs them.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use sunset_instance::{Claim, InstanceId};
use sunset_modrinth::{Kind, Project};
use sunset_types::{
    Droppable, GamePolicy, Loader, LoaderPolicy, LoaderSpec, ModKey, ModSpec, PackPolicy, PackSpec,
    Side, Spec,
};

use crate::jobs::{EventKind, JobCtx, Step};
use crate::{Launcher, Question};

/// What can be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Mod,
    ResourcePack,
    ShaderPack,
    Pack,
}

/// A project that was added, or was there already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub key: ModKey,
    pub title: String,
    pub content: Content,
    /// It was in `instance.toml` before, and nothing changed for it.
    pub already: bool,
    /// The loader the instance was given, as a pack needs it.
    pub loader: Option<Loader>,
    /// A pack's: the game version now follows the pack's, instead of the latest.
    pub follows: bool,
}

/// An instance that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub id: InstanceId,
    pub folder: PathBuf,
    /// Its pack, if it was given one.
    pub pack: Option<Added>,
}

#[derive(Debug, thiserror::Error)]
pub enum AddError {
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("Modrinth has no project {0}")]
    NotFound(String),
    #[error("{title} isn't a mod, resource pack, shader pack or modpack")]
    Unsupported { title: String },
    #[error("{title} isn't a modpack")]
    NotAPack { title: String },
    #[error("{0} can't be added yet")]
    NotYet(&'static str),
    #[error("{title} is a mod, and the instance runs vanilla: give it a loader first")]
    NoLoader { title: String },
    #[error("{title} is a resource or shader pack, and a server has none")]
    ServerContent { title: String },
    #[error("{title} has no version the launcher can install")]
    NoPackVersions { title: String },
    #[error("an instance has one pack at most, and this one has {has} already")]
    OtherPack { has: ModKey },
    #[error("an instance has one pack at most: {0} and {1} can't both be added")]
    TwoPacks(String, String),
    #[error("a server runs only once Minecraft's EULA is accepted, so none was made")]
    Eula,
    #[error("only a server can be made in a folder of its own, for now")]
    PortableClient,
    #[error("adding was cancelled")]
    Cancelled,
}

/// A project to add, looked up.
struct Found {
    project: Project,
    content: Content,
    /// A pack's: the loader its newest version runs on.
    loader: Option<Loader>,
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
    let mut found: Vec<Found> = Vec::new();
    for (done, query) in wanted.iter().enumerate() {
        if ctx.cancel().is_cancelled() {
            return Err(AddError::Cancelled);
        }
        let project = find(launcher, query)?;
        let content = content(&project, &spec)?;
        // The same one, asked for twice, is added once.
        if !found.iter().any(|f| f.project.key == project.key) {
            let loader = match content {
                Content::Pack => check_pack(&spec, &found, &project, launcher)?,
                _ => None,
            };
            found.push(Found { project, content, loader });
        }
        ctx.send(EventKind::Progress { done: done + 1, of: wanted.len() });
    }
    let mut added = Vec::new();
    claim.edit(|spec| {
        for Found { project, content, loader } in found {
            added.push(match content {
                Content::Pack => put_pack(spec, project, loader),
                _ => {
                    let already = has(spec, &project.key);
                    if !already && let Some(list) = list(spec, content) {
                        list.push(ModSpec::new(project.key.clone()));
                    }
                    let (key, title) = (project.key, project.title);
                    Added { key, title, content, already, loader: None, follows: false }
                }
            });
        }
    })?;
    Ok(added)
}

/// Minecraft's EULA, which a server's player accepts.
pub const EULA: &str = "https://aka.ms/MinecraftEULA";

/// Makes an instance from `spec`, with the pack `pack` if given, looked up
/// first. A server is made only once its EULA is accepted, and has an
/// `eula.txt` that says so.
pub(crate) fn create(
    launcher: &Launcher,
    mut spec: Spec,
    pack: Option<&str>,
    folder: Option<&Path>,
    ctx: &JobCtx,
) -> Result<Made, AddError> {
    if folder.is_some() && spec.game.side == Side::Client {
        return Err(AddError::PortableClient);
    }
    let pack = match pack {
        Some(query) => {
            ctx.send(EventKind::Step(Step::Fetching));
            let project = find(launcher, query)?;
            if project.kind != Kind::Modpack {
                return Err(AddError::NotAPack { title: project.title });
            }
            let loader = pack_loader(launcher, &project)?;
            Some(put_pack(&mut spec, project, loader))
        }
        None => None,
    };
    let eula = match spec.game.side {
        Side::Client => None,
        Side::Server => match ctx.ask(EULA.to_owned(), Question::Eula) {
            Some(true) => Some(eula("when this server was made")),
            _ if ctx.cancel().is_cancelled() => return Err(AddError::Cancelled),
            _ => return Err(AddError::Eula),
        },
    };
    if ctx.cancel().is_cancelled() {
        return Err(AddError::Cancelled);
    }
    let files: Vec<(&str, &str)> = eula.iter().map(|text| ("eula.txt", text.as_str())).collect();
    let instance = match folder {
        Some(folder) => launcher.instances().create_in(folder, &spec, &files)?,
        None => launcher.instances().create_with(&spec, &files)?,
    };
    Ok(Made { id: instance.id().clone(), folder: instance.folder().to_owned(), pack })
}

/// What the server reads to know that its EULA was accepted, as the server
/// writes it, with when: `on` says on what occasion.
pub(crate) fn eula(on: &str) -> String {
    let day = Timestamp::now().strftime("%Y-%m-%d");
    format!("#Accepted in Sunset Launcher on {day} (UTC), {on}: {EULA}\neula=true\n")
}

/// That `project`, a pack, can be added to an instance with `spec` along with
/// `found`. The loader it runs on.
fn check_pack(
    spec: &Spec,
    found: &[Found],
    project: &Project,
    launcher: &Launcher,
) -> Result<Option<Loader>, AddError> {
    if let Some(has) = spec.pack.as_ref().filter(|p| p.key != project.key) {
        return Err(AddError::OtherPack { has: has.key.clone() });
    }
    if let Some(other) = found.iter().find(|f| f.content == Content::Pack) {
        return Err(AddError::TwoPacks(other.project.title.clone(), project.title.clone()));
    }
    pack_loader(launcher, project)
}

/// The loader the pack's newest version runs on, if any.
fn pack_loader(launcher: &Launcher, project: &Project) -> Result<Option<Loader>, AddError> {
    let versions = launcher.sources().pack_versions(&project.key)?.unwrap_or_default();
    let newest = versions.iter().max_by_key(|v| v.version.published);
    let no_versions = || AddError::NoPackVersions { title: project.title.clone() };
    let loaders = &newest.ok_or_else(no_versions)?.version.loaders;
    match loaders.first() {
        None => Ok(None),
        Some(_) if loaders.contains(&Loader::Fabric) => Ok(Some(Loader::Fabric)),
        Some(_) => Err(AddError::NotYet("a NeoForge pack")),
    }
}

/// Gives `spec` the pack, and the loader it runs on if it has none. A game
/// version that isn't pinned follows the pack's from then on.
fn put_pack(spec: &mut Spec, project: Project, loader: Option<Loader>) -> Added {
    let (key, title) = (project.key, project.title);
    if spec.pack.as_ref().is_some_and(|p| p.key == key) {
        let content = Content::Pack;
        return Added { key, title, content, already: true, loader: None, follows: false };
    }
    spec.pack = Some(PackSpec {
        key: key.clone(),
        policy: PackPolicy::LATEST,
        version: None,
        droppable: Droppable::Auto,
        disabled: Vec::new(),
        enabled: Vec::new(),
    });
    let follows =
        matches!(spec.game.policy, GamePolicy::LatestRelease | GamePolicy::LatestSnapshot);
    if follows {
        spec.game.policy = GamePolicy::FollowPack;
    }
    let loader = loader.filter(|_| spec.loader.is_none());
    if let Some(kind) = loader {
        spec.loader = Some(LoaderSpec { kind, policy: LoaderPolicy::Latest, version: None });
    }
    Added { key, title, content: Content::Pack, already: false, loader, follows }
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
        Kind::ResourcePack | Kind::ShaderPack if spec.game.side == Side::Server => {
            Err(AddError::ServerContent { title: title() })
        }
        Kind::ResourcePack => Ok(Content::ResourcePack),
        Kind::ShaderPack => Ok(Content::ShaderPack),
        Kind::Modpack => Ok(Content::Pack),
        Kind::Other => Err(AddError::Unsupported { title: title() }),
    }
}

fn has(spec: &Spec, key: &ModKey) -> bool {
    let pack = spec.pack.as_ref().is_some_and(|pack| pack.key == *key);
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    pack || lists.iter().any(|list| list.iter().any(|m| m.key == *key))
}

/// The list it goes on. A pack doesn't go on one.
fn list(spec: &mut Spec, content: Content) -> Option<&mut Vec<ModSpec>> {
    match content {
        Content::Mod => Some(&mut spec.mods),
        Content::ResourcePack => Some(&mut spec.resource_packs),
        Content::ShaderPack => Some(&mut spec.shader_packs),
        Content::Pack => None,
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
