// SPDX-License-Identifier: GPL-2.0-or-later
//! Adding mods, resource packs, shader packs and a pack to an instance's
//! `instance.toml`, and making instances. The next update installs them.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use sunset_instance::{Claim, InstanceId};
use sunset_store::{JarError, Store, read_jar};
use sunset_types::{
    Droppable, FileName, GamePolicy, Group, Jar, Loader, LoaderPolicy, LoaderSpec, ModKey, ModSpec,
    PackPolicy, PackSpec, Side, Spec,
};
use zip::ZipArchive;

use crate::identify::{self, Candidate, Identified, Tracking};
use crate::jobs::{EventKind, JobCtx, Step};
use crate::{Kind, Launcher, Project, Question};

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
    /// A local jar's: the local jar of the same mod it took the place of, by
    /// its file's name, or its key.
    pub replaces: Option<String>,
    /// A local file's that a platform has, and that follows its project there
    /// from now on, as the user chose: what the file is called. `key` and
    /// `title` are the project's.
    pub from_file: Option<String>,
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
    #[error("there is no project {0}")]
    NotFound(String),
    #[error(
        "`{0}` isn't a kind of project: it's mod (m), modpack (mp), resourcepack (rp) or \
         shaderpack (sp)"
    )]
    UnknownKind(String),
    #[error(
        "CurseForge needs an API key, and this build has none: give one as `api-key` under \
         `[curseforge]` in {}",
        .0.display()
    )]
    NoKey(PathBuf),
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
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
    #[error("{}: {source}", .file.display())]
    File { file: PathBuf, source: std::io::Error },
    #[error("{} can't be read: {source}", .file.display())]
    Unreadable { file: PathBuf, source: sunset_store::JarError },
    #[error("{} isn't a Fabric mod: it has no fabric.mod.json", .file.display())]
    NotAMod { file: PathBuf },
    #[error(
        "{} is neither a mod (a .jar) nor a resource or shader pack (a .zip with pack.mcmeta or \
         shaders/ in it)",
        .file.display()
    )]
    UnknownFile { file: PathBuf },
    #[error(
        "{} is {mod_id}, which the instance has already as {has}: `sunset remove` takes that \
         off first",
        .file.display()
    )]
    SameMod { file: PathBuf, mod_id: String, has: String },
    #[error("adding was cancelled")]
    Cancelled,
}

/// A project to add, looked up.
struct Found {
    project: Project,
    content: Content,
    /// A pack's: the loader its newest version runs on.
    loader: Option<Loader>,
    /// A local file's.
    local: Option<Local>,
}

/// A local file, read and stored.
struct Local {
    file_name: Option<FileName>,
    /// The local jar of the same mod it takes the place of, and its name.
    replaces: Option<(ModKey, String)>,
}

/// Looks every one of `wanted` up first, so that if any can't be added, nothing
/// is. Each is a Modrinth project's slug or id, `modrinth:<id>`, a CurseForge
/// project's `curseforge:<id or slug>`, the project's page on either site, or a
/// local file's path (see [`local_path`]). `mr:` and `cf:` do for `modrinth:`
/// and `curseforge:`.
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
        let (project, content, local) = match local_path(query) {
            Some(path) => {
                let (project, content, local) = self::local(launcher, claim, &spec, path)?;
                (project, content, Some(local))
            }
            None => {
                let project = find(launcher, query)?;
                let content = content(&project, &spec)?;
                (project, content, None)
            }
        };
        // The same one, asked for twice, is added once.
        if !found.iter().any(|f| f.project.key == project.key) {
            let loader = match content {
                Content::Pack => check_pack(&spec, &found, &project, launcher)?,
                _ => None,
            };
            found.push(Found { project, content, loader, local });
        }
        ctx.send(EventKind::Progress { done: done + 1, of: wanted.len() });
    }
    let (identified, tracking) = offer(launcher, &spec, &found, ctx)?;
    let mut added = Vec::new();
    claim.edit(|spec| {
        for Found { project, content, loader, local } in found {
            added.push(match content {
                Content::Pack => put_pack(spec, project, loader),
                _ => {
                    let already = has(spec, &project.key);
                    let (file_name, replaced) = match local {
                        Some(local) => (local.file_name, local.replaces),
                        None => (None, None),
                    };
                    let mut replaces = None;
                    if !already && let Some(list) = list(spec, content) {
                        let new = ModSpec { file_name, ..ModSpec::new(project.key.clone()) };
                        let old = replaced.and_then(|(key, name)| {
                            let at = list.iter().position(|m| m.key == key)?;
                            Some((at, name))
                        });
                        match old {
                            // With the settings it had.
                            Some((at, name)) => {
                                list[at].key = new.key;
                                list[at].file_name = new.file_name;
                                replaces = Some(name);
                            }
                            None => list.push(new),
                        }
                    }
                    let (key, title) = (project.key, project.title);
                    let follows = false;
                    let from_file = None;
                    Added {
                        key,
                        title,
                        content,
                        already,
                        loader: None,
                        follows,
                        replaces,
                        from_file,
                    }
                }
            });
        }
        identify::apply(spec, &identified, &tracking);
    })?;
    if let Tracking::Chosen(chosen) = &tracking {
        for file in identified.into_iter().filter(|f| chosen.contains(&f.local)) {
            if let Some(a) = added.iter_mut().find(|a| a.key == file.local) {
                a.from_file = Some(std::mem::replace(&mut a.title, file.project.title));
                a.key = file.project.key;
                a.already = false;
            }
        }
    }
    Ok(added)
}

/// Asks whether the local files in `found` that a platform has follow their
/// projects there. Each is asked about again, if the user chose before to
/// keep it as it is: adding it again is how to change that.
fn offer(
    launcher: &Launcher,
    spec: &Spec,
    found: &[Found],
    ctx: &JobCtx,
) -> Result<(Vec<Identified>, Tracking), AddError> {
    let candidates: Vec<Candidate> = found
        .iter()
        .filter(|f| f.local.is_some())
        .map(|f| Candidate {
            key: f.project.key.clone(),
            name: f.project.title.clone(),
            kind: f.project.kind,
        })
        .collect();
    // Offline, they are added as they are, and the next update asks.
    let identified = match candidates.is_empty() {
        true => Vec::new(),
        false => identify::identify(launcher, spec, &candidates).unwrap_or_default(),
    };
    if identified.is_empty() {
        return Ok((identified, Tracking::Later));
    }
    match ctx.ask(identified.clone(), Question::Track) {
        Some(tracking) => Ok((identified, tracking)),
        None => Err(AddError::Cancelled),
    }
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
        let (already, follows) = (true, false);
        let (replaces, from_file) = (None, None);
        return Added { key, title, content, already, loader: None, follows, replaces, from_file };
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
    let (content, already, replaces, from_file) = (Content::Pack, false, None, None);
    Added { key, title, content, already, loader, follows, replaces, from_file }
}

/// `query` as a local file's path: one ending in `.jar` or `.zip`, or one with
/// a path separator in it that isn't a project's page.
pub(crate) fn local_path(query: &str) -> Option<&Path> {
    let lower = query.trim().to_ascii_lowercase();
    if lower.ends_with(".jar") || lower.ends_with(".zip") {
        return Some(Path::new(query));
    }
    let sites = ["modrinth.com/", "www.modrinth.com/", "curseforge.com/", "www.curseforge.com/"];
    let page = lower.contains("://") || sites.iter().any(|site| lower.starts_with(site));
    let path = query.contains('/') || query.contains(std::path::MAIN_SEPARATOR);
    (path && !page).then_some(Path::new(query))
}

/// Reads a local file to know what it is, and copies it into the store: a
/// `.jar` that is a Fabric mod, or a `.zip` that is a resource pack
/// (`pack.mcmeta`) or shader pack (`shaders/`).
fn local(
    launcher: &Launcher,
    claim: &Claim,
    spec: &Spec,
    path: &Path,
) -> Result<(Project, Content, Local), AddError> {
    let file = || path.to_owned();
    let name = path.file_name().unwrap_or(path.as_os_str());
    let title = name.to_string_lossy().into_owned();
    let lower = title.to_ascii_lowercase();
    let open = || File::open(path).map_err(|source| AddError::File { file: file(), source });
    let (content, mod_id) = if lower.ends_with(".jar") {
        let jar = read_jar(BufReader::new(open()?));
        match jar.map_err(|source| AddError::Unreadable { file: file(), source })? {
            Jar::Read(meta) => (Content::Mod, Some(meta.id)),
            _ => return Err(AddError::NotAMod { file: file() }),
        }
    } else if lower.ends_with(".zip") {
        let zip = ZipArchive::new(BufReader::new(open()?));
        let zip =
            zip.map_err(|e| AddError::Unreadable { file: file(), source: JarError::Zip(e) })?;
        let mut names = zip.file_names();
        match () {
            _ if zip.index_for_name("pack.mcmeta").is_some() => (Content::ResourcePack, None),
            _ if names.any(|n| n.is_ok_and(|n| n.starts_with("shaders/"))) => {
                (Content::ShaderPack, None)
            }
            _ => return Err(AddError::UnknownFile { file: file() }),
        }
    } else {
        return Err(AddError::UnknownFile { file: file() });
    };
    match content {
        Content::Mod if spec.loader.is_none() => return Err(AddError::NoLoader { title }),
        Content::ResourcePack | Content::ShaderPack if spec.game.side == Side::Server => {
            return Err(AddError::ServerContent { title });
        }
        _ => {}
    }
    let store = launcher.store();
    let replaces = match &mod_id {
        Some(id) => same_mod(store, claim, spec, id, path)?,
        None => None,
    };
    let hash = store.import(path)?;
    let key = ModKey::Local(Box::new(hash));
    let kind = match content {
        Content::Mod => Kind::Mod,
        Content::ResourcePack => Kind::ResourcePack,
        _ => Kind::ShaderPack,
    };
    let file_name = name.to_str().and_then(|n| n.parse().ok());
    let project = Project { key, slug: String::new(), title, kind };
    Ok((project, content, Local { file_name, replaces }))
}

/// The local jar the user added of the mod `id`, if there is one. Another of
/// theirs, from a platform, can't be added alongside.
fn same_mod(
    store: &Store,
    claim: &Claim,
    spec: &Spec,
    id: &str,
    path: &Path,
) -> Result<Option<(ModKey, String)>, AddError> {
    for m in spec.mods.iter() {
        let ModKey::Local(hash) = &m.key else { continue };
        // One that's gone from the store can't be told.
        let Ok(jar) = store.jar(hash) else { continue };
        if jar.meta().is_some_and(|meta| meta.id == id) {
            let name = m.file_name.as_ref().map_or_else(|| m.key.to_string(), |f| f.to_string());
            return Ok(Some((m.key.clone(), name)));
        }
    }
    let lock = claim.lock()?;
    let user = lock.iter().flat_map(|l| &l.mods).filter(|m| m.group == Group::User);
    let added = |key: &ModKey| spec.mods.iter().any(|m| m.key == *key);
    if let Some(m) = user.into_iter().find(|m| m.mod_id.as_deref() == Some(id) && added(&m.key)) {
        let has = m.file_name.as_ref().map_or_else(|| m.key.to_string(), |f| f.to_string());
        let (file, mod_id) = (path.to_owned(), id.to_owned());
        return Err(AddError::SameMod { file, mod_id, has });
    }
    Ok(None)
}

pub(crate) fn find(launcher: &Launcher, query: &str) -> Result<Project, AddError> {
    let sources = launcher.sources();
    let lookup = lookup(query)?;
    if matches!(lookup, Lookup::Key(ModKey::CurseForge(_)) | Lookup::Kind(..) | Lookup::Slug(..))
        && !sources.curseforge()
    {
        return Err(AddError::NoKey(launcher.dirs().settings()));
    }
    let project = match lookup {
        Lookup::Key(key) => sources.project(&key)?,
        Lookup::Kind(key, kind) => sources.project(&key)?.filter(|p| p.kind == kind),
        Lookup::Slug(slug, kind) => sources.project_by_slug(&slug, kind)?,
    };
    project.ok_or_else(|| AddError::NotFound(query.to_owned()))
}

/// How a project is looked up.
#[derive(Debug, PartialEq, Eq)]
enum Lookup {
    /// A Modrinth project's slug does for its id.
    Key(ModKey),
    /// A project that has to be of this kind.
    Kind(ModKey, Kind),
    /// A CurseForge project's slug, which is only unique for one kind.
    Slug(String, Kind),
}

fn lookup(query: &str) -> Result<Lookup, AddError> {
    let query = query.trim();
    let not_found = || AddError::NotFound(query.to_owned());
    if let Ok(key) = query.parse::<ModKey>() {
        return match key {
            ModKey::CurseForge(id) => curseforge(query, &id),
            // A local file is added by its path, and its key is the file's hash.
            ModKey::Local(_) => Err(AddError::NotFound(query.to_owned())),
            key => Ok(Lookup::Key(key)),
        };
    }
    let page = |site: &str| {
        ["https://", "http://", ""]
            .iter()
            .filter_map(|scheme| query.strip_prefix(scheme))
            .find_map(|rest| rest.strip_prefix(site).or(rest.strip_prefix(&format!("www.{site}"))))
    };
    // modrinth.com/<kind>/<slug>, maybe with more after it.
    if let Some(path) = page("modrinth.com/") {
        let slug = path.split('/').nth(1).filter(|slug| !slug.is_empty());
        return slug
            .map(|slug| Lookup::Key(ModKey::Modrinth(slug.to_owned())))
            .ok_or_else(not_found);
    }
    // curseforge.com/minecraft/<kind>/<slug>, maybe with more after it.
    if let Some(path) = page("curseforge.com/") {
        let mut parts = path.split('/');
        let (game, kind, slug) = (parts.next(), parts.next(), parts.next());
        let slug = slug.filter(|slug| !slug.is_empty() && game == Some("minecraft"));
        let kind = match kind {
            Some("mc-mods") => Kind::Mod,
            Some("modpacks") => Kind::Modpack,
            Some("texture-packs") => Kind::ResourcePack,
            Some("shaders") => Kind::ShaderPack,
            _ => Kind::Other,
        };
        return slug.map(|slug| Lookup::Slug(slug.to_owned(), kind)).ok_or_else(not_found);
    }
    Ok(Lookup::Key(ModKey::Modrinth(query.to_owned())))
}

/// `curseforge:<id or slug>`, which may say the kind it is between them:
/// `curseforge:mod:sodium`, `cf:rp:12`.
fn curseforge(query: &str, id: &str) -> Result<Lookup, AddError> {
    let (kind, id) = match id.split_once(':') {
        Some((kind, id)) => {
            let kind = match kind {
                "mod" | "m" => Kind::Mod,
                "modpack" | "mp" => Kind::Modpack,
                "resourcepack" | "rp" => Kind::ResourcePack,
                "shaderpack" | "shader" | "sp" => Kind::ShaderPack,
                _ => return Err(AddError::UnknownKind(kind.to_owned())),
            };
            (Some(kind), id)
        }
        None => (None, id),
    };
    if id.is_empty() {
        return Err(AddError::NotFound(query.to_owned()));
    }
    let key = ModKey::CurseForge(id.to_owned());
    Ok(match (id.bytes().all(|b| b.is_ascii_digit()), kind) {
        (true, None) => Lookup::Key(key),
        (true, Some(kind)) => Lookup::Kind(key, kind),
        (false, kind) => Lookup::Slug(id.to_owned(), kind.unwrap_or(Kind::Other)),
    })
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

    fn modrinth(query: &str) -> Option<String> {
        match lookup(query) {
            Ok(Lookup::Key(ModKey::Modrinth(id))) => Some(id),
            _ => None,
        }
    }

    fn curseforge(query: &str) -> Option<Lookup> {
        lookup(query).ok().filter(|l| !matches!(l, Lookup::Key(ModKey::Modrinth(_))))
    }

    #[test]
    fn files_are_told_by_their_paths() {
        for file in ["./sodium.jar", "mods/x", "Faithful.ZIP", "a.jar", "/tmp/shady"] {
            assert!(local_path(file).is_some(), "{file}");
        }
        for project in [
            "sodium",
            "mr:AANobbMI",
            "cf:mod:jei",
            "https://modrinth.com/mod/sodium",
            "modrinth.com/mod/sodium",
            "www.curseforge.com/minecraft/mc-mods/jei",
        ] {
            assert!(local_path(project).is_none(), "{project}");
        }
    }

    #[test]
    fn projects_are_found_in_several_ways() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(modrinth("sodium"), some("sodium"));
        assert_eq!(modrinth("modrinth:AANobbMI"), some("AANobbMI"));
        assert_eq!(modrinth("mr:AANobbMI"), some("AANobbMI"));
        assert_eq!(modrinth("https://modrinth.com/mod/sodium"), some("sodium"));
        assert_eq!(
            modrinth("modrinth.com/shader/complementary-reimagined/versions"),
            some("complementary-reimagined")
        );
        assert_eq!(
            modrinth("https://www.modrinth.com/resourcepack/fresh-animations"),
            some("fresh-animations")
        );
        assert_eq!(modrinth("https://modrinth.com/mod/"), None);
    }

    #[test]
    fn so_are_curseforges() {
        let id = |id: &str| Some(Lookup::Key(ModKey::CurseForge(id.into())));
        let slug = |slug: &str, kind| Some(Lookup::Slug(slug.into(), kind));
        assert_eq!(curseforge("curseforge:394468"), id("394468"));
        assert_eq!(curseforge("cf:394468"), id("394468"));
        assert_eq!(curseforge("cf:sodium"), slug("sodium", Kind::Other));
        assert_eq!(curseforge("cf:mod:sodium"), slug("sodium", Kind::Mod));
        assert_eq!(curseforge("cf:m:sodium"), slug("sodium", Kind::Mod));
        assert_eq!(curseforge("curseforge:modpack:atm"), slug("atm", Kind::Modpack));
        assert_eq!(curseforge("cf:mp:atm"), slug("atm", Kind::Modpack));
        assert_eq!(curseforge("cf:resourcepack:fresh"), slug("fresh", Kind::ResourcePack));
        assert_eq!(curseforge("cf:rp:fresh"), slug("fresh", Kind::ResourcePack));
        assert_eq!(curseforge("cf:shaderpack:bsl"), slug("bsl", Kind::ShaderPack));
        assert_eq!(curseforge("cf:shader:bsl"), slug("bsl", Kind::ShaderPack));
        assert_eq!(curseforge("cf:sp:bsl"), slug("bsl", Kind::ShaderPack));
        let typed = Some(Lookup::Kind(ModKey::CurseForge("394468".into()), Kind::Mod));
        assert_eq!(curseforge("cf:m:394468"), typed);
        assert!(matches!(lookup("cf:plugin:x"), Err(AddError::UnknownKind(k)) if k == "plugin"));
        assert_eq!(curseforge("cf:m:"), None);
        assert_eq!(
            curseforge("https://www.curseforge.com/minecraft/mc-mods/sodium"),
            slug("sodium", Kind::Mod)
        );
        assert_eq!(
            curseforge("curseforge.com/minecraft/texture-packs/fresh-animations/files/all"),
            slug("fresh-animations", Kind::ResourcePack)
        );
        assert_eq!(
            curseforge("https://curseforge.com/minecraft/shaders/complementary-reimagined"),
            slug("complementary-reimagined", Kind::ShaderPack)
        );
        assert_eq!(
            curseforge("https://www.curseforge.com/minecraft/modpacks/all-the-mods-10"),
            slug("all-the-mods-10", Kind::Modpack)
        );
        assert_eq!(curseforge("https://www.curseforge.com/minecraft/mc-mods/"), None);
        assert_eq!(curseforge("https://www.curseforge.com/sims4/mods/x"), None);
    }
}
