// SPDX-License-Identifier: GPL-2.0-or-later
use std::ffi::OsString;
use std::path::{PathBuf, absolute};

use crate::CoreError;

/// Where the launcher keeps everything (`<data>`) and its settings (`<config>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub data: PathBuf,
    pub config: PathBuf,
}

impl Dirs {
    /// The platform's usual folders, or those `SUNSET_DATA_DIR` and
    /// `SUNSET_CONFIG_DIR` name.
    pub fn from_env() -> Result<Self, CoreError> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let dirs = find(var, std::env::home_dir()).ok_or(CoreError::NoHome)?;
        let absolute = |path: PathBuf| absolute(&path).map_err(crate::file_error(&path));
        Ok(Self { data: absolute(dirs.data)?, config: absolute(dirs.config)? })
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings.toml")
    }

    /// The accounts added, and which is the default.
    pub fn accounts(&self) -> PathBuf {
        self.data.join("accounts.toml")
    }
}

fn find(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Option<Dirs> {
    let data = var("SUNSET_DATA_DIR").map(PathBuf::from);
    let config = var("SUNSET_CONFIG_DIR").map(PathBuf::from);
    if let (Some(data), Some(config)) = (&data, &config) {
        return Some(Dirs { data: data.clone(), config: config.clone() });
    }
    let usual = usual(var, home)?;
    Some(Dirs { data: data.unwrap_or(usual.data), config: config.unwrap_or(usual.config) })
}

fn usual(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Option<Dirs> {
    if cfg!(windows) {
        let folder = PathBuf::from(var("APPDATA")?).join("SunsetLauncher");
        Some(Dirs { data: folder.clone(), config: folder })
    } else if cfg!(target_os = "macos") {
        let folder = home?.join("Library/Application Support/SunsetLauncher");
        Some(Dirs { data: folder.clone(), config: folder })
    } else {
        // The XDG specification says to ignore a relative path.
        let xdg = |name, otherwise: &str| {
            let path = var(name).map(PathBuf::from).filter(|path| path.is_absolute());
            Some(path.or_else(|| home.as_ref().map(|home| home.join(otherwise)))?.join(NAME))
        };
        Some(Dirs {
            data: xdg("XDG_DATA_HOME", ".local/share")?,
            config: xdg("XDG_CONFIG_HOME", ".config")?,
        })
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

    #[test]
    fn named_folders_come_first() {
        let set = &[("SUNSET_DATA_DIR", "/d"), ("SUNSET_CONFIG_DIR", "/c")];
        let dirs = find(vars(set), None).unwrap();
        assert_eq!(dirs, Dirs { data: "/d".into(), config: "/c".into() });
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
    #[cfg(windows)]
    fn appdata() {
        let dirs = find(vars(&[("APPDATA", r"C:\Users\u\AppData\Roaming")]), None).unwrap();
        assert_eq!(dirs.data, Path::new(r"C:\Users\u\AppData\Roaming\SunsetLauncher"));
        assert_eq!(dirs.config, dirs.data);
        assert_eq!(find(vars(&[]), Some(r"C:\Users\u".into())), None);
    }
}
