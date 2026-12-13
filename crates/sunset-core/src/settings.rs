// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;
use sunset_curseforge::Key;
use sunset_types::{AtLaunch, BackupSpec, ByteSize, JavaSpec, Spec, UpdateSpec};

use crate::CoreError;

/// `settings.toml`: the launcher's defaults, which each `instance.toml` can
/// override. The user writes it; the launcher only reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub java: JavaSpec,
    #[serde(default)]
    pub updates: UpdateSpec,
    #[serde(default)]
    pub backups: BackupSpec,
    #[serde(default)]
    pub curseforge: CurseForgeSettings,
}

/// `[curseforge]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct CurseForgeSettings {
    /// Used over the one the launcher was built with, if any.
    pub api_key: Option<Key>,
}

/// How many backups of each world are kept, and how much room they may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backups {
    pub keep: u32,
    pub size_budget: Option<ByteSize>,
}

const KEEP: u32 = 5;

impl Settings {
    /// The defaults if there is no file.
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(crate::file_error(path)(e)),
        };
        let bad = |why| CoreError::Settings { path: path.to_owned(), why };
        let settings: Self = toml::from_str(&text).map_err(|e| bad(e.to_string()))?;
        settings.java.check().map_err(|e| bad(e.to_string()))?;
        Ok(settings)
    }

    /// `[java]` for this instance: each of its settings, or else the launcher's.
    pub fn java(&self, spec: &Spec) -> JavaSpec {
        let (mine, theirs) = (&self.java, &spec.java);
        JavaSpec {
            path: theirs.path.clone().or_else(|| mine.path.clone()),
            memory: theirs.memory.or(mine.memory),
            arguments: theirs.arguments.clone().or_else(|| mine.arguments.clone()),
        }
    }

    /// The user's CurseForge API key, or else the one built in.
    pub fn curseforge_key(&self) -> Option<Key> {
        self.curseforge.api_key.clone().or_else(Key::built_in)
    }

    pub fn at_launch(&self, spec: &Spec) -> AtLaunch {
        spec.updates.at_launch.or(self.updates.at_launch).unwrap_or(AtLaunch::Ask)
    }

    pub fn backups(&self, spec: &Spec) -> Backups {
        let (mine, theirs) = (&self.backups, &spec.backups);
        Backups {
            keep: theirs.keep.or(mine.keep).unwrap_or(KEEP),
            size_budget: theirs.size_budget.or(mine.size_budget),
        }
    }
}
