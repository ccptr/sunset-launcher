// SPDX-License-Identifier: GPL-2.0-or-later
//! Reading Prism Launcher's `accounts.json`, which is never written
//! (ARCHITECTURE.md, Prism Launcher accounts).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Deserialize;
use sunset_types::Token;

use crate::{AuthError, file};

/// The only format of Prism's file that is read: 11.1.1's.
pub const PRISM_FORMAT: i64 = 3;
pub(crate) const FILE: &str = "accounts.json";
/// Far more than any list of accounts.
const MAX_FILE: u64 = 16 << 20;

/// An account in Prism's file, as far as the launcher reads it. Those without a
/// Minecraft profile, and of types Prism doesn't know either, are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrismAccount {
    pub kind: PrismKind,
    /// The Minecraft profile's, without dashes.
    pub id: String,
    pub name: String,
    pub token: Option<PrismToken>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrismKind {
    Microsoft,
    /// Made up in Prism, and never usable here.
    Offline,
}

/// The Minecraft access token. Prism's refresh token isn't read at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrismToken {
    pub token: Token,
    pub expires: Option<Timestamp>,
}

impl PrismToken {
    pub fn has_expired(&self, now: Timestamp) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }
}

/// Every account in `<folder>/accounts.json`.
pub fn read_prism(folder: &Path) -> Result<Vec<PrismAccount>, AuthError> {
    let path = folder.join(FILE);
    let Some(bytes) = file::read(&path, MAX_FILE)? else {
        return Err(AuthError::File { path, source: std::io::ErrorKind::NotFound.into() });
    };
    parse(&path, &bytes)
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<PrismAccount>, AuthError> {
    let error = |source| AuthError::PrismJson { path: path.to_owned(), source };
    #[derive(Deserialize)]
    struct Version {
        #[serde(rename = "formatVersion", default)]
        format: serde_json::Value,
    }
    // First, since nothing is known about what another format has in it.
    let Version { format } = serde_json::from_slice(bytes).map_err(error)?;
    if format.as_i64() != Some(PRISM_FORMAT) {
        let found = match format {
            serde_json::Value::Null => "none".to_owned(),
            other => other.to_string(),
        };
        return Err(AuthError::PrismFormat { path: path.to_owned(), found });
    }
    let raw: RawFile = serde_json::from_slice(bytes).map_err(error)?;
    Ok(raw.accounts.into_iter().filter_map(RawAccount::read).collect())
}

/// Only what is read. Everything else in the file, the refresh tokens with it,
/// is skipped over without being kept.
#[derive(Deserialize)]
struct RawFile {
    #[serde(default)]
    accounts: Vec<RawAccount>,
}

#[derive(Deserialize)]
struct RawAccount {
    #[serde(rename = "type")]
    kind: Option<String>,
    profile: Option<RawProfile>,
    /// The Minecraft access token, under its old name.
    ygg: Option<RawToken>,
}

#[derive(Deserialize)]
struct RawProfile {
    id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct RawToken {
    token: Option<String>,
    /// In seconds.
    exp: Option<f64>,
}

impl RawAccount {
    fn read(self) -> Option<PrismAccount> {
        let kind = match self.kind.as_deref()? {
            "MSA" => PrismKind::Microsoft,
            "Offline" => PrismKind::Offline,
            _ => return None,
        };
        let profile = self.profile?;
        let (id, name) = (profile.id?, profile.name?);
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || name.is_empty() {
            return None;
        }
        let token = self.ygg.and_then(|ygg| {
            let token = ygg.token.filter(|token| !token.is_empty())?;
            #[expect(clippy::cast_possible_truncation, reason = "seconds as Prism writes them")]
            let expires = ygg.exp.and_then(|exp| Timestamp::from_second(exp as i64).ok());
            Some(PrismToken { token: Token::new(token), expires })
        });
        Some(PrismAccount { kind, id: id.to_ascii_lowercase(), name, token })
    }
}

/// The folders where Prism may keep its accounts, those that have them, the most
/// likely first. A portable Prism's isn't among them.
pub fn prism_folders() -> Vec<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let candidates = candidates(var, std::env::home_dir());
    candidates.into_iter().filter(|folder| folder.join(FILE).is_file()).collect()
}

fn candidates(var: impl Fn(&str) -> Option<OsString>, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> =
        var("PRISMLAUNCHER_DATA_DIR").map(PathBuf::from).into_iter().collect();
    if cfg!(windows) {
        folders.extend(var("APPDATA").map(|appdata| PathBuf::from(appdata).join("PrismLauncher")));
    } else if cfg!(target_os = "macos") {
        let support = home.map(|home| home.join("Library/Application Support/PrismLauncher"));
        folders.extend(support);
    } else {
        let data = var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|data| data.is_absolute())
            .or_else(|| home.as_ref().map(|home| home.join(".local/share")));
        folders.extend(data.map(|data| data.join("PrismLauncher")));
        let flatpak = ".var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher";
        folders.extend(home.map(|home| home.join(flatpak)));
    }
    folders
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_folder_named_comes_first() {
        let var = |name: &str| match name {
            "PRISMLAUNCHER_DATA_DIR" => Some("/elsewhere".into()),
            "APPDATA" => Some(r"C:\Users\u\AppData\Roaming".into()),
            _ => None,
        };
        let folders = candidates(var, Some("/home/u".into()));
        assert_eq!(folders[0], Path::new("/elsewhere"));
        if cfg!(windows) {
            assert_eq!(folders[1], Path::new(r"C:\Users\u\AppData\Roaming\PrismLauncher"));
        } else if cfg!(target_os = "macos") {
            assert_eq!(folders[1], Path::new("/home/u/Library/Application Support/PrismLauncher"));
        } else {
            let flatpak = "/home/u/.var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher";
            let expected = [Path::new("/home/u/.local/share/PrismLauncher"), Path::new(flatpak)];
            assert_eq!(folders[1..], expected);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn xdg_data_home_is_used_if_absolute() {
        let folders = |data: &'static str| {
            let var = move |name: &str| (name == "XDG_DATA_HOME").then(|| data.into());
            candidates(var, Some("/home/u".into()))[0].clone()
        };
        assert_eq!(folders("/data"), Path::new("/data/PrismLauncher"));
        assert_eq!(folders("data"), Path::new("/home/u/.local/share/PrismLauncher"));
    }
}
