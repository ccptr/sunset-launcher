// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use crate::{FileName, ParseError, serde_as_string};

/// Where a pack puts a file: a path from `game/`, with forward slashes. It
/// stays in there, and can be written on every platform. Never in `mods/`, as
/// the jars a pack has there are mods.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackPath(String);

impl PackPath {
    /// So that there is room to add something to a name, as file systems allow
    /// 255 bytes.
    const MAX_NAME: usize = 240;

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The world it is part of, if it is in `saves/`: the path of its folder.
    pub fn world(&self) -> Option<Self> {
        let (folder, rest) = self.0.split_once('/')?;
        let name = rest.split('/').next()?;
        same_name(folder, "saves").then(|| Self(format!("{folder}/{name}")))
    }

    /// What tells it apart from others on a file system that ignores case.
    pub fn folded(&self) -> String {
        self.0.to_uppercase()
    }
}

impl fmt::Display for PackPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PackPath {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let (first, rest) = s.split_once('/').unwrap_or((s, ""));
        let taken = same_name(first, "mods") || (rest.is_empty() && same_name(first, "saves"));
        match !taken && s.split('/').all(is_portable) {
            true => Ok(Self(s.to_owned())),
            false => Err(ParseError::new("path for a pack's file", s)),
        }
    }
}

serde_as_string!(PackPath);

/// Two paths that are in each other's place: the same on a file system that
/// ignores case, or one where the other's folder would be.
pub fn overlap<'a>(
    paths: impl IntoIterator<Item = &'a PackPath>,
) -> Option<(&'a PackPath, &'a PackPath)> {
    let mut seen = HashMap::new();
    let mut all = Vec::new();
    for path in paths {
        let folded = path.folded();
        if let Some(other) = seen.insert(folded.clone(), path) {
            return Some((other, path));
        }
        all.push((folded, path));
    }
    for (folded, path) in &all {
        for (i, _) in folded.match_indices('/') {
            if let Some(other) = seen.get(&folded[..i]) {
                return Some((other, path));
            }
        }
    }
    None
}

/// Whether file systems that ignore case could take one for the other. Uppercase
/// also catches letters that only have it in common, such as `ſ` and `s`.
fn same_name(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

fn is_portable(name: &str) -> bool {
    // Windows ignores what comes after the first dot, and these in any case.
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_uppercase();
    let numbered = |device: &str| {
        let n = stem.strip_prefix(device).map(|n| n.chars().collect::<Vec<_>>());
        matches!(n.as_deref(), Some(['0'..='9' | '¹' | '²' | '³']))
    };
    let device = matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || numbered("COM")
        || numbered("LPT");
    name.parse::<FileName>().is_ok()
        && name.len() <= PackPath::MAX_NAME
        // Windows drops them, so it could be another name there.
        && !name.ends_with(['.', ' '])
        && !name.contains(['<', '>', '"', '|', '?', '*'])
        && !device
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_in_the_game_folder() {
        for path in [
            "options.txt",
            "config/sodium-options.json",
            "config/.hidden/a b.toml",
            "resourcepacks/ü.zip",
            "saves/World/level.dat",
            "config/mods/a.json",
            "modsettings/a",
            "console.txt",
            "com10.txt",
        ] {
            assert_eq!(path.parse::<PackPath>().unwrap().as_str(), path);
        }
        for path in [
            "",
            "/",
            "/a",
            "a/",
            "a//b",
            ".",
            "..",
            "../a",
            "a/../../b",
            "a/./b",
            "a\\b",
            "C:/a",
            "C:a",
            "a/\0",
            "a/b\n",
            "a/.. /b",
            "a/.../b",
            "a./b",
            "a /b",
            "a/b?",
            "a/NUL",
            "a/nul.txt",
            "Com1.cfg",
            "lpt¹",
            "aux /b",
            "conin$",
        ] {
            assert!(path.parse::<PackPath>().is_err(), "{path:?}");
        }
        assert!("a".repeat(240).parse::<PackPath>().is_ok());
        assert!("a".repeat(241).parse::<PackPath>().is_err());
    }

    #[test]
    fn mods_are_not_files() {
        for path in ["mods", "mods/a.jar", "Mods/a.jar", "mod\u{17f}/a.jar", "mods/1.21/a.jar"] {
            assert!(path.parse::<PackPath>().is_err(), "{path:?}");
        }
    }

    #[test]
    fn overlaps() {
        let paths =
            |list: &[&str]| -> Vec<PackPath> { list.iter().map(|p| p.parse().unwrap()).collect() };
        let found = |list: &[&str]| {
            let paths = paths(list);
            overlap(&paths).map(|(a, b)| (a.to_string(), b.to_string()))
        };
        assert_eq!(
            found(&["config/a.json", "config/b.json", "config"]),
            Some(("config".into(), "config/a.json".into()))
        );
        assert_eq!(
            found(&["config/A.json", "config/a.json"]),
            Some(("config/A.json".into(), "config/a.json".into()))
        );
        assert_eq!(found(&["Config", "config/a/b"]), Some(("Config".into(), "config/a/b".into())));
        assert_eq!(found(&["config/a", "config/ab", "configs/a"]), None);
    }

    #[test]
    fn worlds() {
        let world = |path: &str| path.parse::<PackPath>().unwrap().world().map(|w| w.to_string());
        assert_eq!(world("saves/A/region/r.0.0.mca").as_deref(), Some("saves/A"));
        assert_eq!(world("Saves/A/level.dat").as_deref(), Some("Saves/A"));
        assert_eq!(world("saves/readme.txt").as_deref(), Some("saves/readme.txt"));
        assert_eq!(world("config/saves/A/level.dat"), None);
        assert_eq!(world("options.txt"), None);
        assert!("saves".parse::<PackPath>().is_err());
    }
}
