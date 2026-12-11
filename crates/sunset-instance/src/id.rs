// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use sunset_types::{FileName, ParseError};

/// Which instance: the name of its folder in `<data>/instances`, or for a
/// portable one, its folder. Unlike the instance's own name, it never changes
/// unless the user renames or moves the folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceId(Kind);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Named(FileName),
    /// Absolute and without links, so that a folder has one id however it's
    /// reached.
    Portable(PathBuf),
}

impl InstanceId {
    /// A portable instance's, from its folder, which has to be there. Whether
    /// there is an instance in it is for [`Instances::get`] to say.
    ///
    /// [`Instances::get`]: crate::Instances::get
    pub fn portable(folder: &Path) -> io::Result<Self> {
        Ok(Self(Kind::Portable(real(folder)?)))
    }

    /// The name of its folder in `<data>/instances`; `None` for a portable one.
    pub fn name(&self) -> Option<&str> {
        match &self.0 {
            Kind::Named(name) => Some(name.as_str()),
            Kind::Portable(_) => None,
        }
    }

    /// A portable one's folder.
    pub fn folder(&self) -> Option<&Path> {
        match &self.0 {
            Kind::Named(_) => None,
            Kind::Portable(folder) => Some(folder),
        }
    }

    /// The first ids to try for a new instance, best first.
    pub(crate) fn candidates(name: &str) -> impl Iterator<Item = Self> {
        let slug = slug(name);
        (1..)
            .map(move |n| match n {
                1 => slug.clone(),
                n => format!("{slug}-{n}"),
            })
            // A slug is always a file name.
            .filter_map(|id| id.parse().ok())
    }
}

/// Shown by its name, or a portable one by its folder's.
impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Kind::Named(name) => name.fmt(f),
            Kind::Portable(folder) => match folder.file_name() {
                Some(name) => name.to_string_lossy().fmt(f),
                None => folder.display().fmt(f),
            },
        }
    }
}

impl FromStr for InstanceId {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let error = || ParseError { what: "instance id", value: s.to_owned() };
        match s.starts_with('.') {
            true => Err(error()),
            false => s.parse().map(|name| Self(Kind::Named(name))).map_err(|_| error()),
        }
    }
}

/// `path`, absolute and without links. On Windows without `\\?\` when
/// it can, as not every program takes such a path, the game included.
pub(crate) fn real(path: &Path) -> io::Result<PathBuf> {
    let real = path.canonicalize()?;
    #[cfg(windows)]
    {
        // A drive's path, short enough to do without.
        let text = real.to_str().unwrap_or("");
        let drive = text.get(4..).filter(|rest| {
            let rest = rest.as_bytes();
            rest.len() >= 3 && rest[0].is_ascii_alphabetic() && rest[1..3] == *b":\\"
        });
        if let Some(drive) = drive.filter(|d| text.starts_with(r"\\?\") && d.len() < 260) {
            return Ok(PathBuf::from(drive));
        }
    }
    Ok(real)
}

/// A folder name that works everywhere.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    match slug {
        "" => "instance".to_owned(),
        _ if is_reserved(slug) => format!("instance-{slug}"),
        _ => slug.to_owned(),
    }
}

/// Names Windows keeps for devices.
fn is_reserved(slug: &str) -> bool {
    let port = |p| slug.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0");
    matches!(slug, "con" | "prn" | "aux" | "nul") || port("com") || port("lpt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        for (name, expected) in [
            ("Vanilla+", "vanilla"),
            ("My  Main (1.21) World!", "my-main-1-21-world"),
            ("  ", "instance"),
            ("新しい世界", "instance"),
            ("../../etc", "etc"),
            ("CON", "instance-con"),
            ("com1", "instance-com1"),
            ("common", "common"),
            ("Été", "t"),
        ] {
            assert_eq!(slug(name), expected, "{name}");
        }
        assert!(slug(&"a b ".repeat(40)).len() <= 40);
        let ids: Vec<_> = InstanceId::candidates("A").take(3).map(|i| i.to_string()).collect();
        assert_eq!(ids, ["a", "a-2", "a-3"]);
    }

    #[test]
    fn ids_are_folders() {
        assert_eq!("My Copy".parse::<InstanceId>().unwrap().name(), Some("My Copy"));
        for id in ["", ".", "..", ".hidden", "a/b", "a\\b", "C:"] {
            assert!(id.parse::<InstanceId>().is_err(), "{id}");
        }
    }

    #[test]
    fn portable_ids_are_real_folders() {
        let folder = std::env::temp_dir().join(format!("sunset-id-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("server")).unwrap();
        let id = InstanceId::portable(&folder.join("server")).unwrap();
        assert_eq!(InstanceId::portable(&folder.join("server/../server/.")).unwrap(), id);
        assert_eq!((id.to_string().as_str(), id.name()), ("server", None));
        assert!(id.folder().unwrap().is_absolute());
        // Not a verbatim path, which the game wouldn't take.
        assert!(!id.folder().unwrap().to_string_lossy().starts_with(r"\\?\"));
        assert_ne!(id, "server".parse().unwrap());
        assert!(InstanceId::portable(&folder.join("missing")).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
