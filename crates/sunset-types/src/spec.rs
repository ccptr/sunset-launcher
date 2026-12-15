// SPDX-License-Identifier: GPL-2.0-or-later
//! `instance.toml`: what the user wants.

use serde::{Deserialize, Serialize};

use crate::{
    ByteSize, Droppable, FileHash, FileName, GamePolicy, GameVersionId, Loader, LoaderPolicy,
    ModKey, PackPolicy, Side, Source, VersionId, VersionPolicy,
};

/// The format version of `instance.toml` and `instance.lock`.
pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawSpec", into = "RawSpec")]
pub struct Spec {
    pub name: String,
    /// Who plays: an account's id. Absent, the default account.
    pub account: Option<String>,
    pub game: GameSpec,
    pub loader: Option<LoaderSpec>,
    pub pack: Option<PackSpec>,
    pub mods: Vec<ModSpec>,
    pub resource_packs: Vec<ModSpec>,
    pub shader_packs: Vec<ModSpec>,
    pub java: JavaSpec,
    pub updates: UpdateSpec,
    pub backups: BackupSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct GameSpec {
    #[serde(default = "java")]
    pub runtime: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub side: Side,
    pub policy: GamePolicy,
    /// Only read when the policy is `exact`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<GameVersionId>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub april_fools: bool,
    /// For a server: its jars and start scripts are kept in its folder, so that
    /// it runs with Java alone, without the launcher.
    #[serde(default, skip_serializing_if = "is_false")]
    pub standalone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoaderSpec {
    pub kind: Loader,
    #[serde(default)]
    pub policy: LoaderPolicy,
    /// Only read when the policy is `exact`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawPack", into = "RawPack")]
pub struct PackSpec {
    /// Never `Local`.
    pub key: ModKey,
    pub policy: PackPolicy,
    pub version: Option<VersionId>,
    pub droppable: Droppable,
    /// What the user turned off in the pack: mod ids or keys, and the paths of
    /// its other files.
    pub disabled: Vec<String>,
    /// What the user turned back on, the same way, so that it isn't asked about
    /// again before it's installed.
    pub enabled: Vec<String>,
}

/// A mod, resource pack or shader pack the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawMod", into = "RawMod")]
pub struct ModSpec {
    pub key: ModKey,
    /// What a local file was called. Only local ones have it.
    pub file_name: Option<FileName>,
    pub policy: VersionPolicy,
    pub version: Option<VersionId>,
    pub droppable: Droppable,
    pub enabled: bool,
    /// A local file's: `false` once the user chose to keep it as it is rather
    /// than follow its project on a platform that has it. Until then, updates
    /// look it up, and offer that.
    pub track: bool,
}

impl ModSpec {
    pub fn new(key: ModKey) -> Self {
        Self {
            key,
            file_name: None,
            policy: VersionPolicy::Latest,
            version: None,
            droppable: Droppable::Auto,
            enabled: true,
            track: true,
        }
    }
}

/// The least memory that can be set, with which the game may just start.
const LEAST_MEMORY: ByteSize = ByteSize(512 << 20);

/// Overrides of `settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JavaSpec {
    /// The user's own `java`, instead of the one Mojang provides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// How much the game may use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<ByteSize>,
    /// For the JVM, instead of those Mojang suggests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Vec<String>>,
}

impl JavaSpec {
    /// Whether it makes sense, here or in `settings.toml`.
    pub fn check(&self) -> Result<(), SpecError> {
        match self.memory.is_some_and(|memory| memory < LEAST_MEMORY) {
            true => Err(SpecError::LittleMemory),
            false => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AtLaunch {
    Ask,
    Before,
    After,
}

/// Overrides of `settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct UpdateSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_launch: Option<AtLaunch>,
}

/// Overrides of `settings.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct BackupSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_budget: Option<ByteSize>,
}

/// Something in `instance.toml` that parses but doesn't make sense.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SpecError {
    #[error("format {0} is newer than this launcher understands (it knows up to {FORMAT})")]
    Format(u32),
    #[error("game.policy = \"exact\" needs game.version")]
    NoGameVersion,
    #[error("game.policy = \"follow-pack\" needs a [pack]")]
    NoPack,
    #[error("loader.policy = \"exact\" needs loader.version")]
    NoLoaderVersion,
    #[error("java.memory has to be at least {LEAST_MEMORY}")]
    LittleMemory,
    #[error("a pack can't be a local file")]
    LocalPack,
    #[error("source = \"local\" needs file, and nothing else does")]
    LocalFile,
    #[error("only source = \"local\" has a file-name")]
    LocalName,
    #[error("only source = \"local\" has track")]
    LocalTrack,
    #[error("source = \"modrinth\" and source = \"curseforge\" need project")]
    NoProject,
    #[error("{0} is listed twice")]
    Twice(ModKey),
    #[error("a server doesn't sign in, so it has no account")]
    ServerAccount,
    #[error("a server has no resource or shader packs")]
    ServerContent,
    #[error("only a server can be standalone")]
    ClientStandalone,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
struct RawSpec {
    format: u32,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    game: GameSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loader: Option<LoaderSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pack: Option<PackSpec>,
    #[serde(default, rename = "mod", skip_serializing_if = "Vec::is_empty")]
    mods: Vec<ModSpec>,
    #[serde(default, rename = "resource-pack", skip_serializing_if = "Vec::is_empty")]
    resource_packs: Vec<ModSpec>,
    #[serde(default, rename = "shader-pack", skip_serializing_if = "Vec::is_empty")]
    shader_packs: Vec<ModSpec>,
    #[serde(default, skip_serializing_if = "is_default")]
    java: JavaSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    updates: UpdateSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    backups: BackupSpec,
}

impl TryFrom<RawSpec> for Spec {
    type Error = SpecError;

    fn try_from(raw: RawSpec) -> Result<Self, SpecError> {
        if raw.format > FORMAT {
            return Err(SpecError::Format(raw.format));
        }
        if raw.game.policy == GamePolicy::Exact && raw.game.version.is_none() {
            return Err(SpecError::NoGameVersion);
        }
        if raw.game.policy == GamePolicy::FollowPack && raw.pack.is_none() {
            return Err(SpecError::NoPack);
        }
        if let Some(loader) = &raw.loader
            && loader.policy == LoaderPolicy::Exact
            && loader.version.is_none()
        {
            return Err(SpecError::NoLoaderVersion);
        }
        if raw.game.side == Side::Client && raw.game.standalone {
            return Err(SpecError::ClientStandalone);
        }
        if raw.game.side == Side::Server {
            if raw.account.is_some() {
                return Err(SpecError::ServerAccount);
            }
            if !raw.resource_packs.is_empty() || !raw.shader_packs.is_empty() {
                return Err(SpecError::ServerContent);
            }
        }
        raw.java.check()?;
        for list in [&raw.mods, &raw.resource_packs, &raw.shader_packs] {
            for (i, m) in list.iter().enumerate() {
                if list[..i].iter().any(|other| other.key == m.key) {
                    return Err(SpecError::Twice(m.key.clone()));
                }
            }
        }
        Ok(Self {
            name: raw.name,
            account: raw.account,
            game: raw.game,
            loader: raw.loader,
            pack: raw.pack,
            mods: raw.mods,
            resource_packs: raw.resource_packs,
            shader_packs: raw.shader_packs,
            java: raw.java,
            updates: raw.updates,
            backups: raw.backups,
        })
    }
}

impl From<Spec> for RawSpec {
    fn from(spec: Spec) -> Self {
        Self {
            format: FORMAT,
            name: spec.name,
            account: spec.account,
            game: spec.game,
            loader: spec.loader,
            pack: spec.pack,
            mods: spec.mods,
            resource_packs: spec.resource_packs,
            shader_packs: spec.shader_packs,
            java: spec.java,
            updates: spec.updates,
            backups: spec.backups,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPack {
    source: Source,
    project: String,
    #[serde(default, skip_serializing_if = "is_default")]
    policy: PackPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<VersionId>,
    #[serde(default, skip_serializing_if = "is_default")]
    droppable: Droppable,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disabled: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    enabled: Vec<String>,
}

impl TryFrom<RawPack> for PackSpec {
    type Error = SpecError;

    fn try_from(raw: RawPack) -> Result<Self, SpecError> {
        Ok(Self {
            key: match raw.source {
                Source::Modrinth => ModKey::Modrinth(raw.project),
                Source::CurseForge => ModKey::CurseForge(raw.project),
                Source::Local => return Err(SpecError::LocalPack),
            },
            policy: raw.policy,
            version: raw.version,
            droppable: raw.droppable,
            disabled: raw.disabled,
            enabled: raw.enabled,
        })
    }
}

impl From<PackSpec> for RawPack {
    fn from(spec: PackSpec) -> Self {
        Self {
            source: spec.key.source(),
            project: match spec.key {
                ModKey::Modrinth(id) | ModKey::CurseForge(id) => id,
                ModKey::Local(hash) => hash.to_string(),
            },
            policy: spec.policy,
            version: spec.version,
            droppable: spec.droppable,
            disabled: spec.disabled,
            enabled: spec.enabled,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMod {
    source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<FileHash>,
    #[serde(default, rename = "file-name", skip_serializing_if = "Option::is_none")]
    file_name: Option<FileName>,
    #[serde(default, skip_serializing_if = "is_default")]
    policy: VersionPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<VersionId>,
    #[serde(default, skip_serializing_if = "is_default")]
    droppable: Droppable,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    enabled: bool,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    track: bool,
}

impl TryFrom<RawMod> for ModSpec {
    type Error = SpecError;

    fn try_from(raw: RawMod) -> Result<Self, SpecError> {
        if raw.file_name.is_some() && raw.source != Source::Local {
            return Err(SpecError::LocalName);
        }
        if !raw.track && raw.source != Source::Local {
            return Err(SpecError::LocalTrack);
        }
        Ok(Self {
            key: match (raw.source, raw.project, raw.file) {
                (Source::Local, None, Some(file)) => ModKey::Local(Box::new(file)),
                (Source::Local, ..) | (_, _, Some(_)) => return Err(SpecError::LocalFile),
                (Source::Modrinth, Some(id), None) => ModKey::Modrinth(id),
                (Source::CurseForge, Some(id), None) => ModKey::CurseForge(id),
                (_, None, None) => return Err(SpecError::NoProject),
            },
            file_name: raw.file_name,
            policy: raw.policy,
            version: raw.version,
            droppable: raw.droppable,
            enabled: raw.enabled,
            track: raw.track,
        })
    }
}

impl From<ModSpec> for RawMod {
    fn from(spec: ModSpec) -> Self {
        let source = spec.key.source();
        let (project, file) = match spec.key {
            ModKey::Modrinth(id) | ModKey::CurseForge(id) => (Some(id), None),
            ModKey::Local(hash) => (None, Some(*hash)),
        };
        Self {
            source,
            project,
            file,
            file_name: spec.file_name,
            policy: spec.policy,
            version: spec.version,
            droppable: spec.droppable,
            enabled: spec.enabled,
            track: spec.track,
        }
    }
}

fn java() -> String {
    "java".to_owned()
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_default<T: Default + PartialEq>(t: &T) -> bool {
    *t == T::default()
}
