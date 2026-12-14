// SPDX-License-Identifier: GPL-2.0-or-later
//! Dedicated servers. Since 1.18 the server jar holds the server and its
//! libraries, and unpacks them into the folder it's started in. They are
//! unpacked once per version instead, so that a loader can start the server
//! itself and nothing lands among the server's own files.

use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

use sunset_mojang::{FilePath, Folder};
use sunset_types::FileName;
use zip::ZipArchive;
use zip::result::ZipError;

use crate::file::{Unpack, unpack};
use crate::{LaunchCtx, LaunchError};

/// Longest list that is read. Real ones have less than 10 KiB.
const MAX_LIST: u64 = 1 << 20;

/// What starts a version's server, apart from what a loader adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerJars {
    pub main_class: String,
    pub classpath: Vec<PathBuf>,
}

/// Unpacks the server, if it's a bundle. What is there already with the right
/// size is left alone, unless `ctx` says to read it and it differs: a running
/// server may be using it.
pub fn prepare(
    id: &FileName,
    folder: &Folder,
    ctx: &mut LaunchCtx,
) -> Result<ServerJars, LaunchError> {
    let jar = folder.server(id);
    let bad = |problem: String| LaunchError::Server { jar: jar.clone(), problem };
    let file = File::open(&jar).map_err(|e| bad(e.to_string()))?;
    let mut zip = ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
    let mut text = |name: &str| text(&mut zip, name).map_err(|e| bad(e.to_string()));
    let Some(versions) = text("META-INF/versions.list")? else {
        // Before 1.18 it has everything in it.
        let manifest = text("META-INF/MANIFEST.MF")?.unwrap_or_default();
        let main = manifest.lines().find_map(|line| line.strip_prefix("Main-Class:"));
        let main = main.map(str::trim).filter(|main| !main.is_empty());
        let main = main.ok_or_else(|| bad("it names no class to start".into()))?;
        return Ok(ServerJars { main_class: main.to_owned(), classpath: vec![jar.clone()] });
    };
    let libraries = text("META-INF/libraries.list")?.unwrap_or_default();
    let main = text("META-INF/main-class")?.unwrap_or_default().trim().to_owned();
    if main.is_empty() {
        return Err(bad("it names no class to start".into()));
    }
    let to = folder.unbundled(id);
    let mut classpath = Vec::new();
    // In the order the bundle puts them on the classpath.
    for (kind, list) in [("versions", versions), ("libraries", libraries)] {
        for line in list.lines().filter(|line| !line.trim().is_empty()) {
            // A SHA-256, an id and a path, with tabs between them.
            let path =
                line.split('\t').nth(2).ok_or_else(|| bad(format!("{kind}.list: {line}")))?;
            let path = FilePath::try_from(path.to_owned()).map_err(|e| bad(e.to_string()))?;
            let name = format!("META-INF/{kind}/{path}");
            let target = path.below(&to.join(kind));
            let index = zip.index_for_name(&name);
            let index = index.ok_or_else(|| bad(format!("{name}: {}", ZipError::FileNotFound)))?;
            ctx.stop_if_cancelled()?;
            unpack(&mut zip, index, &target, ctx).map_err(|e| match e {
                Unpack::Zip(e) => bad(format!("{name}: {e}")),
                Unpack::File(path, source) => LaunchError::File { path, source },
            })?;
            classpath.push(target);
        }
    }
    Ok(ServerJars { main_class: main, classpath })
}

/// A small text file in the jar, if it's there.
fn text(zip: &mut ZipArchive<File>, name: &str) -> Result<Option<String>, ZipError> {
    let entry = match zip.by_name(name) {
        Ok(entry) => entry,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    entry.take(MAX_LIST).read_to_string(&mut text)?;
    Ok(Some(text))
}
