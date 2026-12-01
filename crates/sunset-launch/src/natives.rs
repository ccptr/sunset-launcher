// SPDX-License-Identifier: GPL-2.0-or-later
//! Extracting the natives of versions that don't do it themselves, those before
//! 1.19.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sunset_mojang::{BadPath, FilePath, Folder, Native, Platform, VersionInfo};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::LaunchError;
use crate::file::{error, part_path};

/// Where they are, or `None` if the version has none to extract. Those that are
/// there already are left alone: a running game may be using them.
pub fn prepare(
    version: &VersionInfo,
    platform: &Platform,
    folder: &Folder,
) -> Result<Option<PathBuf>, LaunchError> {
    let natives = version.libraries(platform).natives;
    if natives.is_empty() {
        return Ok(None);
    }
    let to = folder.natives(&version.id, platform);
    fs::create_dir_all(&to).map_err(error(&to))?;
    for native in &natives {
        let jar = native.file.place(folder);
        extract(&jar, native, &to).map_err(|e| match e {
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

fn extract(jar: &Path, native: &Native, to: &Path) -> Result<(), Extract> {
    let file = File::open(jar).map_err(|e| Extract::File(jar.to_owned(), e))?;
    let mut zip = ZipArchive::new(file).map_err(Extract::Zip)?;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(Extract::Zip)?;
        let name = entry.name().map_err(Extract::Zip)?.into_owned();
        if entry.is_dir() || native.exclude.iter().any(|start| name.starts_with(start)) {
            continue;
        }
        let path = FilePath::try_from(name).map_err(Extract::Path)?.below(to);
        let size = entry.size();
        if fs::metadata(&path).is_ok_and(|f| f.is_file() && f.len() == size) {
            continue;
        }
        write(entry, size, &path).map_err(|e| Extract::File(path, e))?;
    }
    Ok(())
}

/// Whole, or not at all.
fn write(contents: impl Read, size: u64, to: &Path) -> io::Result<()> {
    let folder = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let part = part_path(folder);
    let written = try_write(contents, size, &part).and_then(|()| fs::rename(&part, to));
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

fn try_write(contents: impl Read, size: u64, part: &Path) -> io::Result<()> {
    let mut file = File::create_new(part)?;
    // One byte more than there should be, so that its end is reached, which is
    // where its checksum is compared.
    let written = io::copy(&mut contents.take(size + 1), &mut file)?;
    if written != size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "it isn't as long as it says"));
    }
    // On disk before it gets its name, so a name never stands for half a file.
    file.sync_all()
}
