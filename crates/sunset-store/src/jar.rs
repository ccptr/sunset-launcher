// SPDX-License-Identifier: GPL-2.0-or-later
//! Jars come from anyone, so nothing in one is trusted to be small or sane.

use std::io::{self, Cursor, Read, Seek};

use sunset_types::{Environment, Jar, JarMeta, Provided};
use zip::ZipArchive;
use zip::result::ZipError;

use crate::fabric;

/// Longest `fabric.mod.json` that is read.
const MAX_METADATA: u64 = 1 << 20;
/// What one jar's bundled jars may unpack to, all together.
const MAX_BUNDLED: u64 = 256 << 20;
const MAX_JARS: u32 = 2048;
/// How deep jars may be bundled in bundled jars.
const MAX_DEPTH: u32 = 8;

#[derive(Debug, thiserror::Error)]
pub enum JarError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("not a readable jar: {0}")]
    Zip(ZipError),
    #[error("fabric.mod.json: {0}")]
    Metadata(String),
    #[error("{0} is too large")]
    TooLarge(String),
    #[error("too many bundled jars")]
    TooMany,
    #[error("jars are bundled too deeply")]
    TooDeep,
}

/// Reads what a jar says about itself and what the jars bundled in it provide.
pub fn read_jar(jar: impl Read + Seek) -> Result<Jar, JarError> {
    let mut left = Budget { bytes: MAX_BUNDLED, jars: MAX_JARS };
    Ok(read(jar, &mut left, 0)?.map_or(Jar::NoMetadata, Jar::Read))
}

struct Budget {
    bytes: u64,
    jars: u32,
}

fn read<R: Read + Seek>(
    jar: R,
    left: &mut Budget,
    depth: u32,
) -> Result<Option<JarMeta>, JarError> {
    let mut zip = ZipArchive::new(jar).map_err(JarError::Zip)?;
    let Some(json) = entry(&mut zip, "fabric.mod.json", MAX_METADATA)? else { return Ok(None) };
    let found = fabric::parse(&json).map_err(JarError::Metadata)?;
    let mut meta = found.meta;
    for name in found.jars {
        if depth == MAX_DEPTH {
            return Err(JarError::TooDeep);
        }
        left.jars = left.jars.checked_sub(1).ok_or(JarError::TooMany)?;
        let Some(bytes) = entry(&mut zip, &name, left.bytes)? else { continue };
        left.bytes -= bytes.len() as u64;
        // Each side loads only what is for it, so where each runs is kept.
        let Some(inner) = read(Cursor::new(bytes), left, depth + 1)? else { continue };
        let side = inner.environment;
        meta.provides.push(Provided { id: inner.id, version: inner.version, environment: side });
        meta.provides.extend(inner.provides.into_iter().filter_map(|p| {
            let environment = match (side, p.environment) {
                (Environment::Any, deeper) => deeper,
                (outer, Environment::Any) => outer,
                // Bundled in a jar for the other side: never loaded.
                (outer, deeper) if outer != deeper => return None,
                (outer, _) => outer,
            };
            Some(Provided { environment, ..p })
        }));
    }
    Ok(Some(meta))
}

/// The entry's contents. Goes by what it unpacks to, not by the size it claims.
fn entry<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, JarError> {
    let file = match zip.by_name(name) {
        Ok(file) => file,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(JarError::Zip(e)),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    match bytes.len() as u64 > limit {
        true => Err(JarError::TooLarge(name.to_owned())),
        false => Ok(Some(bytes)),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::{SimpleFileOptions, ZipWriter};

    use super::*;

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The limit is on all of them together, not on each.
    #[test]
    fn bundled_jars_share_one_limit() {
        let inner = zip(&[("fabric.mod.json", br#"{"schemaVersion":1,"id":"b","version":"1"}"#)]);
        let json = br#"{"schemaVersion":1,"id":"a","version":"1",
            "jars":[{"file":"1"},{"file":"2"}]}"#;
        let outer = zip(&[("fabric.mod.json", json), ("1", &inner), ("2", &inner)]);
        let with = |bytes| read(Cursor::new(&outer), &mut Budget { bytes, jars: 9 }, 0);
        let both = 2 * inner.len() as u64;
        assert_eq!(with(both).unwrap().unwrap().provides.len(), 2);
        let Err(JarError::TooLarge(name)) = with(both - 1) else { panic!() };
        assert_eq!(name, "2");
    }
}
