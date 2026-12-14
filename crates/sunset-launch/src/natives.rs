// SPDX-License-Identifier: GPL-2.0-or-later
//! Extracting the natives of versions that don't do it themselves, those before
//! 1.19.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use sunset_mojang::{BadPath, FilePath, Folder, Native, Platform, VersionInfo};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::file::{Unpack, error, unpack};
use crate::{LaunchCtx, LaunchError};

/// Where they are, or `None` if the version has none to extract. Those that are
/// there already are left alone, unless `ctx` says to read them and they differ:
/// a running game may be using them.
pub fn prepare(
    version: &VersionInfo,
    platform: &Platform,
    folder: &Folder,
    ctx: &mut LaunchCtx,
) -> Result<Option<PathBuf>, LaunchError> {
    let natives = version.libraries(platform).natives;
    if natives.is_empty() {
        return Ok(None);
    }
    let to = folder.natives(&version.id, platform);
    fs::create_dir_all(&to).map_err(error(&to))?;
    for native in &natives {
        ctx.stop_if_cancelled()?;
        let jar = native.file.place(folder);
        extract(&jar, native, &to, ctx).map_err(|e| match e {
            Extract::File(path, source) => LaunchError::File { path, source },
            Extract::Zip(source) => LaunchError::Natives { jar, source },
            Extract::Path(source) => LaunchError::NativesPath { jar, source },
        })?;
    }
    Ok(Some(to))
}

enum Extract {
    File(PathBuf, io::Error),
    Zip(ZipError),
    Path(BadPath),
}

fn extract(jar: &Path, native: &Native, to: &Path, ctx: &mut LaunchCtx) -> Result<(), Extract> {
    let file = File::open(jar).map_err(|e| Extract::File(jar.to_owned(), e))?;
    let mut zip = ZipArchive::new(file).map_err(Extract::Zip)?;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(Extract::Zip)?;
        let name = entry.name().map_err(Extract::Zip)?.into_owned();
        if entry.is_dir() || native.exclude.iter().any(|start| name.starts_with(start)) {
            continue;
        }
        drop(entry);
        let path = FilePath::try_from(name).map_err(Extract::Path)?.below(to);
        unpack(&mut zip, index, &path, ctx).map_err(|e| match e {
            Unpack::Zip(e) => Extract::Zip(e),
            Unpack::File(path, e) => Extract::File(path, e),
        })?;
    }
    Ok(())
}
