// SPDX-License-Identifier: GPL-2.0-or-later
use serde::{Deserialize, Deserializer};
use sunset_net::Download;
use sunset_types::FileName;

use crate::{Folder, Libraries, Library, Platform, RemoteFile, Rule, allowed};

/// A version JSON: what one version needs, and how it's started. Loaders change
/// some of it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub id: FileName,
    /// `release` or `snapshot`. The game shows it unless it's `release`.
    #[serde(rename = "type")]
    pub kind: String,
    pub main_class: String,
    pub java_version: JavaVersion,
    pub arguments: Arguments,
    pub libraries: Vec<Library>,
    pub downloads: Downloads,
    pub asset_index: AssetIndexFile,
    pub logging: Option<Logging>,
}

#[derive(Debug, thiserror::Error)]
pub enum VersionError {
    #[error("not a version the launcher can read: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Minecraft {0} is too old for the launcher, which starts 1.14 and newer")]
    TooOld(String),
    #[error("Mojang has no server for Minecraft {0}")]
    NoServer(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaVersion {
    /// Which of Mojang's runtimes.
    pub component: FileName,
    pub major_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Downloads {
    pub client: RemoteFile,
    /// The dedicated server. Every release has one; an odd April Fools
    /// version may not.
    pub server: Option<RemoteFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndexFile {
    /// What the game is given as `${assets_index_name}`.
    pub id: FileName,
    #[serde(flatten)]
    pub file: RemoteFile,
    /// Of all the assets together.
    pub total_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Logging {
    pub client: Option<LogConfig>,
}

/// Makes the game log as XML.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LogConfig {
    /// With `${path}` for where the file is.
    pub argument: String,
    pub file: LogFile,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LogFile {
    pub id: FileName,
    #[serde(flatten)]
    pub file: RemoteFile,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Arguments {
    pub game: Vec<Argument>,
    pub jvm: Vec<Argument>,
    /// Memory and garbage collection, for who hasn't set their own. Since 26.1.
    #[serde(default)]
    pub default_user_jvm: Vec<Argument>,
}

/// Arguments that are used together, with `${…}` still to be filled in.
#[derive(Debug, Clone, PartialEq)]
pub struct Argument {
    pub values: Vec<String>,
    pub rules: Vec<Rule>,
}

impl<'de> Deserialize<'de> for Argument {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Values {
            One(String),
            Several(Vec<String>),
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Plain(String),
            Ruled {
                value: Values,
                #[serde(default)]
                rules: Vec<Rule>,
            },
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Plain(value) => Self { values: vec![value], rules: Vec::new() },
            Raw::Ruled { value: Values::One(value), rules } => Self { values: vec![value], rules },
            Raw::Ruled { value: Values::Several(values), rules } => Self { values, rules },
        })
    }
}

/// The arguments that are used, in order.
pub fn select<'a>(
    arguments: &'a [Argument],
    platform: &Platform,
    features: &[&str],
) -> Vec<&'a str> {
    let used = arguments.iter().filter(|a| allowed(&a.rules, platform, features));
    used.flat_map(|a| &a.values).map(String::as_str).collect()
}

impl VersionInfo {
    pub fn parse(json: &[u8]) -> Result<Self, VersionError> {
        #[derive(Deserialize)]
        struct Old {
            id: String,
            #[serde(rename = "minecraftArguments")]
            _arguments: String,
        }
        serde_json::from_slice(json).map_err(|e| match serde_json::from_slice::<Old>(json) {
            Ok(old) => VersionError::TooOld(old.id),
            Err(_) => e.into(),
        })
    }

    pub fn libraries(&self, platform: &Platform) -> Libraries<'_> {
        Libraries::new(&self.libraries, platform)
    }

    /// Whether Mojang makes it for the platform. If not, it can't start there
    /// unless something supplies the natives.
    pub fn has_natives_for(&self, platform: &Platform) -> bool {
        self.libraries.iter().any(|l| l.is_lwjgl_for(platform))
    }

    pub fn log_config(&self) -> Option<&LogConfig> {
        self.logging.as_ref()?.client.as_ref()
    }

    /// Leaves out what only the client has: its libraries, arguments and log
    /// configuration. The server's libraries are in its jar, and so is the
    /// class to start, which is left empty here.
    pub fn into_server(&mut self) {
        self.libraries.clear();
        self.arguments = Arguments::default();
        self.logging = None;
        self.main_class.clear();
    }

    /// The server and the libraries a loader added.
    pub fn server_jars(
        &self,
        platform: &Platform,
        folder: &Folder,
    ) -> Result<Vec<Download>, VersionError> {
        let server = self.downloads.server.as_ref();
        let server = server.ok_or_else(|| VersionError::NoServer(self.id.to_string()))?;
        let libraries = self.libraries(platform).classpath;
        Ok([server.download(folder.server(&self.id))]
            .into_iter()
            .chain(libraries.into_iter().map(|jar| jar.download(folder)))
            .collect())
    }

    /// The client and its libraries.
    pub fn jars(&self, platform: &Platform, folder: &Folder) -> Vec<Download> {
        let libraries = self.libraries(platform);
        let jars = libraries.classpath.into_iter().chain(libraries.natives.iter().map(|n| n.file));
        [self.downloads.client.download(folder.client(&self.id))]
            .into_iter()
            .chain(jars.map(|jar| jar.download(folder)))
            .collect()
    }

    /// The asset index and the log configuration. Mojang changes both without
    /// changing their names, as it did against Log4Shell, so one that is there
    /// may be another one.
    pub fn configs(&self, folder: &Folder) -> Vec<Download> {
        let log = self.log_config().map(|log| &log.file);
        let index = &self.asset_index;
        [index.file.download(folder.asset_index(&index.id))]
            .into_iter()
            .chain(log.map(|log| log.file.download(folder.log_config(&log.id))))
            .collect()
    }
}
