// SPDX-License-Identifier: GPL-2.0-or-later
//! Instances as the command line names them: by id, or a portable one by the
//! path to its folder.

use std::iter;
use std::path::{Path, PathBuf, is_separator};
use std::str::FromStr;

use sunset_instance::{InstanceId, real};
use sunset_types::ParseError;

use crate::Fail;

/// An instance as it's given: its id, or the path to a portable one's folder.
/// An argument with a path separator in it, or `.` or `..`, is a path, and
/// anything else an id.
#[derive(Debug, Clone)]
pub enum Target {
    Id(InstanceId),
    Folder(PathBuf),
}

impl FromStr for Target {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        match s == "." || s == ".." || s.contains(is_separator) {
            true => Ok(Self::Folder(s.into())),
            false => s.parse().map(Self::Id),
        }
    }
}

impl Target {
    /// Which instance it names. A folder has to be there; whether it has an
    /// instance in it is for the launcher to say.
    pub fn id(&self) -> Result<InstanceId, Fail> {
        match self {
            Self::Id(id) => Ok(id.clone()),
            Self::Folder(folder) => InstanceId::portable(folder)
                .map_err(|error| format!("{}: {error}", folder.display()).into()),
        }
    }
}

/// How to name it on the command line: its id, or a portable one's folder as a
/// path, from the current directory when it's in or around it, quoted if a
/// shell needs it to be.
pub fn typed(id: &InstanceId) -> String {
    let Some(folder) = id.folder() else { return id.to_string() };
    let path = match std::env::current_dir().and_then(|here| real(&here)) {
        Ok(here) => from(&here, folder),
        Err(_) => folder.to_owned(),
    };
    quote(&path.to_string_lossy())
}

/// `folder` as a path from `here`, which has to be a path too: `.`, `./…` or
/// `..` as far up as needed, or else `folder` as it is.
fn from(here: &Path, folder: &Path) -> PathBuf {
    if let Ok(inside) = folder.strip_prefix(here) {
        return match inside.as_os_str().is_empty() {
            true => ".".into(),
            false => Path::new(".").join(inside),
        };
    }
    match here.strip_prefix(folder) {
        Ok(below) => iter::repeat_n("..", below.components().count()).collect(),
        Err(_) => folder.to_owned(),
    }
}

/// `text` as a shell takes it as one word.
fn quote(text: &str) -> String {
    let plain = |c: char| {
        c.is_ascii_alphanumeric() || "-_./:+@%=,".contains(c) || (cfg!(windows) && c == '\\')
    };
    match (text.is_empty(), text.chars().all(plain), cfg!(windows)) {
        (false, true, _) => text.to_owned(),
        (_, _, true) => format!("\"{text}\""),
        (_, _, false) => format!("'{}'", text.replace('\'', r"'\''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_have_separators_or_are_dots() {
        for path in [".", "..", "./server", "../server", "/srv/mc", "a/b"] {
            assert!(matches!(path.parse(), Ok(Target::Folder(_))), "{path}");
        }
        assert!(matches!("server".parse(), Ok(Target::Id(_))));
        for neither in [".server", "...", ""] {
            assert!(neither.parse::<Target>().is_err(), "{neither}");
        }
        #[cfg(windows)]
        assert!(matches!(r"servers\mine".parse(), Ok(Target::Folder(_))));
        #[cfg(not(windows))]
        assert!(r"servers\mine".parse::<Target>().is_err());
    }

    #[test]
    fn folders_are_typed_from_here() {
        let root = std::env::temp_dir();
        let (srv, here) = (root.join("srv"), root.join("home"));
        let typed = |folder: &Path| from(&here, folder).to_string_lossy().into_owned();
        assert_eq!(typed(&here), ".");
        assert_eq!(typed(&here.join("mine")), Path::new(".").join("mine").to_string_lossy());
        assert_eq!(typed(&root), "..");
        assert_eq!(from(&here.join("mine/world"), &here), Path::new("..").join(".."));
        // Elsewhere, as it is.
        assert_eq!(typed(&srv), srv.to_string_lossy());
        // Each a path when it's read again.
        for folder in [&here, &root, &srv] {
            assert!(matches!(typed(folder).parse(), Ok(Target::Folder(_))));
        }
    }

    #[test]
    fn quoted_as_needed() {
        assert_eq!(quote("./my-server_2"), "./my-server_2");
        #[cfg(not(windows))]
        {
            assert_eq!(quote("./my server"), "'./my server'");
            assert_eq!(quote("./it's"), r"'./it'\''s'");
        }
        #[cfg(windows)]
        assert_eq!(quote(r"C:\my server"), r#""C:\my server""#);
    }
}
