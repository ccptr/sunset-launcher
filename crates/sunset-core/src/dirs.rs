// SPDX-License-Identifier: GPL-2.0-or-later
use std::ffi::OsString;
use std::path::{PathBuf, absolute};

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
        let dirs = find(var, usual).ok_or(CoreError::NoHome)?;
        let absolute = |path: PathBuf| absolute(&path).map_err(crate::file_error(&path));
        Ok(Self {
            data: absolute(dirs.data)?,
            config: absolute(dirs.config)?,
            downloads: downloads(dirs::download_dir(), std::env::home_dir()),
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

fn find(var: impl Fn(&str) -> Option<OsString>, usual: fn() -> Option<Found>) -> Option<Found> {
    let data = var("SUNSET_DATA_DIR").map(PathBuf::from);
    let config = var("SUNSET_CONFIG_DIR").map(PathBuf::from);
    if let (Some(data), Some(config)) = (&data, &config) {
        return Some(Found { data: data.clone(), config: config.clone() });
    }
    let usual = usual()?;
    Some(Found { data: data.unwrap_or(usual.data), config: config.unwrap_or(usual.config) })
}

/// XDG's data and config folders (`XDG_DATA_HOME`, `XDG_CONFIG_HOME`); Roaming
/// AppData on Windows, wherever the user moved it; Application Support on
/// macOS, for both.
fn usual() -> Option<Found> {
    let name = if cfg!(any(windows, target_os = "macos")) { "SunsetLauncher" } else { NAME };
    Some(Found { data: dirs::data_dir()?.join(name), config: dirs::config_dir()?.join(name) })
}

/// The user's downloads folder, from what the system names (`named`). On
/// Windows that's the known folder, which the user may have moved, and on macOS
/// `Downloads` in the home folder, which is also what is guessed if Windows
/// names none. Elsewhere it's the folder `user-dirs.dirs` names, and as
/// xdg-user-dirs and browsers read that file, one it doesn't name, or turns
/// off by naming the home folder, is the home folder.
fn downloads(named: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    match cfg!(any(windows, target_os = "macos")) {
        true => named.or_else(|| Some(home?.join("Downloads"))),
        false => named.or(home),
    }
}

const NAME: &str = "sunset-launcher";

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn vars(set: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        |name| set.iter().find(|(n, _)| *n == name).map(|(_, value)| value.into())
    }

    fn made_up() -> Option<Found> {
        Some(Found { data: "/u/data".into(), config: "/u/config".into() })
    }

    #[test]
    fn named_folders_come_first() {
        let set = &[("SUNSET_DATA_DIR", "/d"), ("SUNSET_CONFIG_DIR", "/c")];
        let dirs = find(vars(set), || None).unwrap();
        assert_eq!(dirs, Found { data: "/d".into(), config: "/c".into() });
        // One named, the other the usual one.
        let dirs = find(vars(&[("SUNSET_DATA_DIR", "/d")]), made_up).unwrap();
        assert_eq!(dirs, Found { data: "/d".into(), config: "/u/config".into() });
        assert_eq!(find(vars(&[]), made_up), made_up());
        assert_eq!(find(vars(&[("SUNSET_DATA_DIR", "/d")]), || None), None);
    }

    #[test]
    fn the_usual_folders_are_the_systems() {
        let Some(usual) = usual() else { return };
        let ends = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(usual.data.is_absolute() && usual.config.is_absolute(), "{usual:?}");
        let name = if cfg!(any(windows, target_os = "macos")) { "SunsetLauncher" } else { NAME };
        assert_eq!((ends(&usual.data), ends(&usual.config)), (name.into(), name.into()));
        assert_eq!(usual.data.parent(), dirs::data_dir().as_deref());
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    fn downloads_are_where_user_dirs_says_or_home() {
        let home = || Some(PathBuf::from("/home/u"));
        let found = downloads(Some("/home/u/dl".into()), home());
        assert_eq!(found.as_deref(), Some(Path::new("/home/u/dl")));
        // Not named, or turned off.
        assert_eq!(downloads(None, home()).as_deref(), Some(Path::new("/home/u")));
        assert_eq!(downloads(None, None), None);
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn downloads_are_where_the_system_says_or_guessed() {
        let found = downloads(Some("/k".into()), Some("/home/u".into()));
        assert_eq!(found.as_deref(), Some(Path::new("/k")));
        let guessed = downloads(None, Some("/home/u".into()));
        assert_eq!(guessed.as_deref(), Some(Path::new("/home/u").join("Downloads").as_path()));
    }

    #[test]
    #[cfg(windows)]
    fn windows_is_asked_where_downloads_go() {
        let found = dirs::download_dir().unwrap();
        println!("{}", found.display());
        assert!(found.is_absolute(), "{found:?}");
    }
}
