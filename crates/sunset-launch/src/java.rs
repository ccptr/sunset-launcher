// SPDX-License-Identifier: GPL-2.0-or-later
//! Getting the Java a version runs on.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sunset_mojang::{FilePath, JavaBuild, JavaEntry, JavaFiles, JavaIndex, JavaVersion, Platform};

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
        wanted: &JavaVersion,
    ) -> Result<PathBuf, LaunchError> {
        match self {
            Self::Own(path) if !path.is_file() => Err(LaunchError::OwnJava { path: path.clone() }),
            Self::Own(path) => match major_version(path) {
                Some(found) if found < wanted.major_version => Err(LaunchError::OldJava {
                    path: path.clone(),
                    found,
                    needed: wanted.major_version,
                }),
                // Newer ones usually work, and what isn't known may.
                _ => Ok(path.clone()),
            },
            Self::Mojang { folder, index } => {
                let component = &wanted.component;
                let none = || LaunchError::NoJava { component: component.to_string() };
                let build = index.find(platform, component).ok_or_else(none)?;
                install(ctx, &folder.join(component.as_str()), build)?.ok_or_else(none)
            }
        }
    }
}

/// What the `release` file that comes with a Java says. Not every one has it.
fn major_version(java: &Path) -> Option<u32> {
    // `/usr/bin/java` and the like are links.
    let java = fs::canonicalize(java).ok()?;
    let home = java.parent()?.parent()?;
    let release = |home: &Path| {
        let mut text = Vec::new();
        File::open(home.join("release")).ok()?.take(MAX_RELEASE).read_to_end(&mut text).ok()?;
        Some(String::from_utf8_lossy(&text).into_owned())
    };
    // Up to Java 8, a JDK has another Java in its `jre`.
    let outer = || home.parent().filter(|_| home.ends_with("jre")).and_then(release);
    parse_major(&release(home).or_else(outer)?)
}

/// Longest `release` file that is read. Real ones have about 1 KiB.
const MAX_RELEASE: u64 = 64 << 10;

/// `JAVA_VERSION="21.0.7"`, or `"1.8.0_202"` for Java 8.
fn parse_major(release: &str) -> Option<u32> {
    let version = release.lines().find_map(|line| line.trim().strip_prefix("JAVA_VERSION="))?;
    let version = version.trim_matches('"');
    let version = version.strip_prefix("1.").unwrap_or(version);
    version.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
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
    ctx.fetch(Step::Java, vec![build.manifest.download(list.clone())], true)?;
    let files = JavaFiles::parse(&read(&list)?)?;
    let folder = folder.join(name);
    ctx.fetch(Step::Java, files.downloads(&folder), false)?;
    // Folders, links and what may be run, which a report leaves as they are.
    if ctx.check.changes() {
        for (path, entry) in files.iter() {
            place(&folder, path, entry)?;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn major_versions() {
        for (version, major) in [
            ("\"1.8.0_202\"", Some(8)),
            ("\"21.0.7\"", Some(21)),
            ("\"25.0.5.1\"", Some(25)),
            ("\"27-ea\"", Some(27)),
            ("17", Some(17)),
            ("\"\"", None),
            ("\"new\"", None),
            ("\"99999999999\"", None),
        ] {
            let release =
                format!("IMPLEMENTOR=\"x\"\r\nJAVA_VERSION={version}\r\nOS_ARCH=\"a\"\r\n");
            assert_eq!(parse_major(&release), major, "{version}");
        }
        assert_eq!(parse_major("JAVA_VERSION_DATE=\"2026-01-01\"\n"), None);
    }
}
