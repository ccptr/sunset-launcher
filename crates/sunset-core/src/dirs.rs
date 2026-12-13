// SPDX-License-Identifier: GPL-2.0-or-later
use std::ffi::OsString;
use std::path::{Path, PathBuf, absolute};

use crate::CoreError;

/// Where the launcher keeps everything (`<data>`) and its settings (`<config>`),
/// and where downloads go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub data: PathBuf,
    pub config: PathBuf,
    /// Where a browser saves what it downloads, watched for the files that only
    /// a person can download. `None` if there's no telling.
    pub downloads: Option<PathBuf>,
}

impl Dirs {
    /// The platform's usual folders, or those `SUNSET_DATA_DIR` and
    /// `SUNSET_CONFIG_DIR` name.
    pub fn from_env() -> Result<Self, CoreError> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = std::env::home_dir();
        let dirs = find(var, home.clone()).ok_or(CoreError::NoHome)?;
        let absolute = |path: PathBuf| absolute(&path).map_err(crate::file_error(&path));
        let user_dirs = |path: PathBuf| std::fs::read_to_string(path).ok();
        Ok(Self {
            data: absolute(dirs.data)?,
            config: absolute(dirs.config)?,
            downloads: downloads(var, home, user_dirs),
        })
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings.toml")
    }

    /// The accounts added, and which is the default.
    pub fn accounts(&self) -> PathBuf {
        self.data.join("accounts.toml")
    }
}

/// Where data and settings go.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    data: PathBuf,
    config: PathBuf,
}

fn find(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Option<Found> {
    let data = var("SUNSET_DATA_DIR").map(PathBuf::from);
    let config = var("SUNSET_CONFIG_DIR").map(PathBuf::from);
    if let (Some(data), Some(config)) = (&data, &config) {
        return Some(Found { data: data.clone(), config: config.clone() });
    }
    let usual = usual(var, home)?;
    Some(Found { data: data.unwrap_or(usual.data), config: config.unwrap_or(usual.config) })
}

fn usual(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Option<Found> {
    if cfg!(windows) {
        let folder = PathBuf::from(var("APPDATA")?).join("SunsetLauncher");
        Some(Found { data: folder.clone(), config: folder })
    } else if cfg!(target_os = "macos") {
        let folder = home?.join("Library/Application Support/SunsetLauncher");
        Some(Found { data: folder.clone(), config: folder })
    } else {
        // The XDG specification says to ignore a relative path.
        let xdg = |name, otherwise: &str| {
            let path = var(name).map(PathBuf::from).filter(|path| path.is_absolute());
            Some(path.or_else(|| home.as_ref().map(|home| home.join(otherwise)))?.join(NAME))
        };
        Some(Found {
            data: xdg("XDG_DATA_HOME", ".local/share")?,
            config: xdg("XDG_CONFIG_HOME", ".config")?,
        })
    }
}

/// The user's downloads folder. On Windows it's the known folder, which the
/// user may have moved; on macOS, and on Windows if that can't be found, it's
/// `Downloads` in the home folder. Elsewhere it's `XDG_DOWNLOAD_DIR`, from the
/// environment or from `user-dirs.dirs`, which `read` reads.
fn downloads(
    var: impl Fn(&str) -> Option<OsString>,
    home: Option<PathBuf>,
    read: impl Fn(PathBuf) -> Option<String>,
) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use known_folders::{KnownFolder, get_known_folder_path};
        if let Some(folder) = get_known_folder_path(KnownFolder::Downloads) {
            return Some(folder);
        }
    }
    if cfg!(any(windows, target_os = "macos")) {
        return Some(home?.join("Downloads"));
    }
    let set = var("XDG_DOWNLOAD_DIR").map(PathBuf::from).filter(|path| path.is_absolute());
    if set.is_some() {
        return set;
    }
    let home = home?;
    let config = var("XDG_CONFIG_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let user_dirs = config.unwrap_or_else(|| home.join(".config")).join("user-dirs.dirs");
    let named = read(user_dirs).and_then(|text| user_dir(&text, "XDG_DOWNLOAD_DIR", &home));
    Some(named.unwrap_or_else(|| home.join("Downloads")))
}

/// A folder `user-dirs.dirs` names: `NAME="$HOME/folder"` or `NAME="/path"`,
/// the last such line. `$HOME` alone is the home folder, which xdg-user-dirs
/// writes when a folder is turned off; that counts as not named.
fn user_dir(text: &str, name: &str, home: &Path) -> Option<PathBuf> {
    let lines = text.lines().map(str::trim).filter(|line| !line.starts_with('#'));
    let value = lines
        .filter_map(|line| line.strip_prefix(name)?.trim_start().strip_prefix('='))
        .next_back()?;
    let value = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    // A backslash keeps the next character as it is.
    let mut chars = value.chars();
    let mut value = String::new();
    while let Some(c) = chars.next() {
        value.push(if c == '\\' { chars.next()? } else { c });
    }
    let path = match value.strip_prefix("$HOME") {
        Some("" | "/") => return None,
        Some(rest) => home.join(rest.strip_prefix('/')?),
        None => PathBuf::from(value),
    };
    path.is_absolute().then_some(path)
}

const NAME: &str = "sunset-launcher";

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(set: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        |name| set.iter().find(|(n, _)| *n == name).map(|(_, value)| value.into())
    }

    #[test]
    fn named_folders_come_first() {
        let set = &[("SUNSET_DATA_DIR", "/d"), ("SUNSET_CONFIG_DIR", "/c")];
        let dirs = find(vars(set), None).unwrap();
        assert_eq!(dirs, Found { data: "/d".into(), config: "/c".into() });
        // One named, the other the usual one.
        let set = &[("SUNSET_DATA_DIR", "/d"), ("APPDATA", r"C:\R"), ("XDG_CONFIG_HOME", "/x")];
        let dirs = find(vars(set), Some("/home/u".into())).unwrap();
        assert_eq!(dirs.data, Path::new("/d"));
        assert_ne!(dirs.config, Path::new("/d"));
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn xdg() {
        let dirs = find(vars(&[]), Some("/home/u".into())).unwrap();
        assert_eq!(dirs.data, Path::new("/home/u/.local/share/sunset-launcher"));
        assert_eq!(dirs.config, Path::new("/home/u/.config/sunset-launcher"));
        let set = &[("XDG_DATA_HOME", "/xd"), ("XDG_CONFIG_HOME", "relative")];
        let dirs = find(vars(set), Some("/home/u".into())).unwrap();
        assert_eq!(dirs.data, Path::new("/xd/sunset-launcher"));
        assert_eq!(dirs.config, Path::new("/home/u/.config/sunset-launcher"));
        assert_eq!(find(vars(&[]), None), None);
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn xdg_downloads() {
        let home = || Some(PathBuf::from("/home/u"));
        let none = |_| None;
        let found = downloads(vars(&[]), home(), none);
        assert_eq!(found.as_deref(), Some(Path::new("/home/u/Downloads")));
        let found = downloads(vars(&[("XDG_DOWNLOAD_DIR", "/dl")]), home(), none);
        assert_eq!(found.as_deref(), Some(Path::new("/dl")));

        // Named in user-dirs.dirs, where XDG_CONFIG_HOME is.
        let user_dirs = |path: PathBuf| {
            assert_eq!(path, Path::new("/x/user-dirs.dirs"));
            Some(
                "# XDG_DOWNLOAD_DIR=\"/no\"\nXDG_DOWNLOAD_DIR=\"$HOME/Down \\\"loads\\\"\"\n"
                    .into(),
            )
        };
        let found = downloads(vars(&[("XDG_CONFIG_HOME", "/x")]), home(), user_dirs);
        assert_eq!(found.as_deref(), Some(Path::new("/home/u/Down \"loads\"")));
        assert_eq!(downloads(vars(&[]), None, none), None);
    }

    #[test]
    #[cfg(unix)]
    fn user_dirs_lines() {
        let home = Path::new("/home/u");
        let dir = |text| user_dir(text, "XDG_DOWNLOAD_DIR", home);
        assert_eq!(dir("XDG_DOWNLOAD_DIR=\"/a\"\nXDG_DOWNLOAD_DIR = \"/b\""), Some("/b".into()));
        assert_eq!(dir("XDG_DOWNLOAD_DIR=\"$HOME/\""), None);
        assert_eq!(dir("XDG_DOWNLOAD_DIR=\"$HOME\""), None);
        assert_eq!(dir("XDG_DOWNLOAD_DIR=\"relative\""), None);
        assert_eq!(dir("XDG_DOWNLOAD_DIR=/unquoted"), None);
        assert_eq!(dir("XDG_DOCUMENTS_DIR=\"/d\""), None);
    }

    #[test]
    #[cfg(windows)]
    fn appdata() {
        let dirs = find(vars(&[("APPDATA", r"C:\Users\u\AppData\Roaming")]), None).unwrap();
        assert_eq!(dirs.data, Path::new(r"C:\Users\u\AppData\Roaming\SunsetLauncher"));
        assert_eq!(dirs.config, dirs.data);
        assert_eq!(find(vars(&[]), Some(r"C:\Users\u".into())), None);
    }

    #[test]
    #[cfg(windows)]
    fn windows_is_asked_where_downloads_go() {
        // Without a home folder to guess from.
        let found = downloads(vars(&[]), None, |_| None).unwrap();
        println!("{}", found.display());
        assert!(found.is_absolute(), "{found:?}");
    }
}
