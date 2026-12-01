// SPDX-License-Identifier: GPL-2.0-or-later
//! Getting the Java a version runs on.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sunset_mojang::{FilePath, JavaBuild, JavaEntry, JavaFiles, JavaIndex, Platform};
use sunset_net::Download;
use sunset_types::FileName;

use crate::file::{self, error, read};
use crate::{LaunchCtx, LaunchError, Step};

#[derive(Debug, Clone)]
pub enum Java {
    /// The one Mojang provides for the version.
    Mojang {
        /// Where they all go.
        folder: PathBuf,
        index: JavaIndex,
    },
    /// The user's own `java`, for any version.
    Own(PathBuf),
}

impl Java {
    /// The `java` to run, once it's there.
    pub fn prepare(
        &self,
        ctx: &mut LaunchCtx,
        platform: &Platform,
        component: &FileName,
    ) -> Result<PathBuf, LaunchError> {
        match self {
            Self::Own(path) if path.is_file() => Ok(path.clone()),
            Self::Own(path) => Err(LaunchError::OwnJava { path: path.clone() }),
            Self::Mojang { folder, index } => {
                let none = || LaunchError::NoJava { component: component.to_string() };
                let build = index.find(platform, component).ok_or_else(none)?;
                install(ctx, &folder.join(component.as_str()), build)?.ok_or_else(none)
            }
        }
    }
}

/// Each build has its own folder, named by the hash of its list of files, so a
/// new one takes nothing away from a game that is running. All of it is checked
/// each time, so one that is only partly there is completed before it's used.
fn install(
    ctx: &mut LaunchCtx,
    folder: &Path,
    build: &JavaBuild,
) -> Result<Option<PathBuf>, LaunchError> {
    let name = build.manifest.sha1.to_string();
    let list = folder.join(format!("{name}.json"));
    ctx.fetch(Step::Java, vec![build.manifest.download(list.clone())], Download::is_intact)?;
    let files = JavaFiles::parse(&read(&list)?)?;
    let folder = folder.join(name);
    ctx.fetch(Step::Java, files.downloads(&folder), Download::is_there)?;
    for (path, entry) in files.iter() {
        place(&folder, path, entry)?;
    }
    Ok(files.java(&folder))
}

/// What there is besides the contents of files.
fn place(folder: &Path, path: &FilePath, entry: &JavaEntry) -> Result<(), LaunchError> {
    let to = path.below(folder);
    let placed = match entry {
        JavaEntry::Directory => fs::create_dir_all(&to),
        JavaEntry::File { executable: true, .. } => make_executable(&to),
        JavaEntry::File { .. } => Ok(()),
        JavaEntry::Link { target } => link(target, &to),
    };
    placed.map_err(error(&to))
}

fn link(target: &str, to: &Path) -> io::Result<()> {
    if fs::read_link(to).is_ok_and(|found| found == Path::new(target)) {
        return Ok(());
    }
    let folder = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let part = file::part_path(folder);
    symlink(target, &part)?;
    let renamed = fs::rename(&part, to);
    if renamed.is_err() {
        let _ = fs::remove_file(&part);
    }
    renamed
}

#[cfg(unix)]
fn symlink(target: &str, to: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, to)
}

/// Mojang's runtimes for Windows have no links.
#[cfg(windows)]
fn symlink(target: &str, to: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, to)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(path)?.permissions().mode();
    match mode & 0o111 {
        0o111 => Ok(()),
        _ => fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o111)),
    }
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> io::Result<()> {
    Ok(())
}
