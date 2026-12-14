// SPDX-License-Identifier: GPL-2.0-or-later
//! CurseForge's modpack zips: `manifest.json`, which names the files to get
//! from CurseForge by their projects' and files' numbers, and its overrides
//! folder, which both sides get.

use std::io::{Read, Seek};

use serde::Deserialize;
use sunset_store::Store;
use sunset_types::{GameVersionId, Loader, ModKey, Side, VersionId};
use zip::ZipArchive;

use crate::inside::{json, read_folders, replace};
use crate::{Error, Listed, MAX_UNPACKED, Pack, PackLoader};

pub(crate) const MANIFEST: &str = "manifest.json";
/// What a modpack's manifest says it is.
const MODPACK: &str = "minecraftModpack";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    minecraft: Minecraft,
    manifest_type: String,
    manifest_version: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    files: Vec<File>,
    /// The folder in the zip, `overrides` if it doesn't say.
    overrides: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Minecraft {
    #[serde(default)]
    version: String,
    #[serde(default)]
    mod_loaders: Vec<ModLoader>,
}

/// Such as `fabric-0.16.9`.
#[derive(Deserialize)]
struct ModLoader {
    id: String,
}

#[derive(Deserialize)]
struct File {
    #[serde(rename = "projectID")]
    project: u64,
    #[serde(rename = "fileID")]
    file: u64,
    #[serde(default = "yes")]
    required: bool,
}

fn yes() -> bool {
    true
}

/// Reads a CurseForge modpack's zip for one side, putting the files it has
/// inside it into the store. What it names on CurseForge is in
/// [`Pack::listed`], for the caller to look up.
pub fn read_curseforge(file: impl Read + Seek, store: &Store, side: Side) -> Result<Pack, Error> {
    read_from(&mut ZipArchive::new(file)?, store, side, MAX_UNPACKED)
}

pub(crate) fn read_from<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    store: &Store,
    side: Side,
    limit: u64,
) -> Result<Pack, Error> {
    let manifest: Manifest = json(zip, MANIFEST, Error::Manifest)?;
    if manifest.manifest_type != MODPACK {
        let kind = manifest.manifest_type;
        return Err(Error::Manifest(format!("it's a {kind:?}, not a {MODPACK:?}")));
    }
    if manifest.manifest_version != 1 {
        return Err(Error::Format(manifest.manifest_version));
    }
    if manifest.minecraft.version.is_empty() {
        return Err(Error::NoGame);
    }
    let mut pack = Pack {
        name: manifest.name,
        version: manifest.version,
        game: GameVersionId::from(manifest.minecraft.version),
        loader: loader(&manifest.minecraft.mod_loaders)?,
        mods: Vec::new(),
        files: Vec::new(),
        listed: Vec::new(),
        left_out: Vec::new(),
    };
    // A project named twice gets the later file.
    for file in manifest.files {
        let project = ModKey::CurseForge(file.project.to_string());
        let same = |l: &Listed| l.project == project;
        let listed = Listed {
            project: project.clone(),
            file: VersionId::from(file.file.to_string()),
            optional: !file.required,
        };
        replace(&mut pack.listed, listed, same);
    }
    let overrides = manifest.overrides.as_deref().map(|o| o.trim_end_matches('/'));
    let overrides = format!("{}/", overrides.filter(|o| !o.is_empty()).unwrap_or("overrides"));
    read_folders(zip, &[&overrides], store, side, limit, &mut pack)?;
    pack.check_overlap()?;
    Ok(pack)
}

/// The loader `fabric-0.16.9` or `neoforge-21.1.77` names, if any.
fn loader(loaders: &[ModLoader]) -> Result<Option<PackLoader>, Error> {
    let mut found = None;
    for ModLoader { id } in loaders {
        let (name, version) = id.split_once('-').unwrap_or((id, ""));
        let kind = match name {
            "fabric" => Loader::Fabric,
            "neoforge" => Loader::NeoForge,
            _ => return Err(Error::Loader(name.to_owned())),
        };
        if found.replace(PackLoader { kind, version: version.to_owned() }).is_some() {
            return Err(Error::Loaders);
        }
    }
    Ok(found)
}
