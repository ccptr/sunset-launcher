// SPDX-License-Identifier: GPL-2.0-or-later
//! The game on Java.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf, absolute};

use sunset_mojang::{Platform, VersionInfo, select};
use sunset_types::JavaSpec;

use crate::file::{clean, error};
use crate::template::Template;
use crate::{Game, GameFiles, Java, LaunchCtx, LaunchError, Prepared, Runtime};

pub(crate) const NAME: &str = "sunset-launcher";
/// For versions that suggest nothing. The same as those that do.
const DEFAULT_MEMORY: &str = "-Xmx4G";
/// What keeps a server from opening a window.
pub(crate) const SERVER_ONLY_CONSOLE: &str = "nogui";

#[derive(Debug, Clone)]
pub struct JavaRuntime {
    pub files: GameFiles,
    pub java: Java,
    /// Its path isn't used; that's up to who chooses `java`.
    pub options: JavaSpec,
    pub game_dir: PathBuf,
    /// Where the game extracts natives to, if it does that itself.
    pub natives: PathBuf,
}

impl Runtime for JavaRuntime {
    fn prepare(&self, ctx: &mut LaunchCtx) -> Result<Prepared, LaunchError> {
        clean(self.files.folder.path());
        if let Java::Mojang { folder, .. } = &self.java {
            clean(folder);
        }
        let game = self.files.prepare(ctx)?;
        let wanted = &game.version.java_version;
        let java = self.java.prepare(ctx, &self.files.platform, wanted)?;
        let server = game.server.is_some();
        let natives = (!server).then_some(&self.natives);
        for folder in [&self.game_dir].into_iter().chain(natives) {
            fs::create_dir_all(folder).map_err(error(folder))?;
        }
        Ok(Prepared {
            program: full(&java)?,
            arguments: self.arguments(&game)?,
            game_dir: full(&self.game_dir)?,
            server,
        })
    }
}

impl JavaRuntime {
    fn arguments(&self, game: &Game) -> Result<Vec<Template>, LaunchError> {
        let GameFiles { folder, platform, .. } = &self.files;
        let version = &game.version;
        let os = OsString::from;
        let classpath = self.classpath(game)?;
        let values: [(&str, OsString); 9] = [
            ("version_name", os(version.id.as_str())),
            ("version_type", os(&version.kind)),
            ("game_directory", full(&self.game_dir)?.into()),
            ("assets_root", full(&folder.assets())?.into()),
            ("assets_index_name", os(version.asset_index.id.as_str())),
            ("natives_directory", full(game.natives.as_ref().unwrap_or(&self.natives))?.into()),
            ("launcher_name", os(NAME)),
            ("launcher_version", os(env!("CARGO_PKG_VERSION"))),
            ("classpath", classpath.clone()),
        ];
        let value =
            |name: &str| values.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_os_str());
        let fill = |argument: &str| Template::new(argument, value);

        let mut arguments: Vec<Template> = Vec::new();
        let user = user_jvm(&self.options, platform, version);
        arguments.extend(user.into_iter().map(Template::text));
        arguments.extend(select(&version.arguments.jvm, platform, &[]).into_iter().map(fill));
        if game.server.is_some() {
            // The client's arguments give it; a server's version has none.
            arguments.extend([Template::text("-cp"), Template::text(classpath)]);
        }
        if let Some(log) = version.log_config() {
            let path = full(&folder.log_config(&log.file.id))?;
            let value = |name: &str| (name == "path").then_some(path.as_os_str());
            arguments.push(Template::new(&log.argument, value));
        }
        arguments.push(Template::text(&version.main_class));
        arguments.extend(select(&version.arguments.game, platform, &[]).into_iter().map(fill));
        if game.server.is_some() {
            // Its console is the launcher's, so it has no window of its own.
            arguments.push(Template::text(SERVER_ONLY_CONSOLE));
        }
        Ok(arguments)
    }

    fn classpath(&self, game: &Game) -> Result<OsString, LaunchError> {
        let GameFiles { folder, platform, .. } = &self.files;
        // This computer's, since the paths are.
        let separator = if cfg!(windows) { ";" } else { ":" };
        let libraries = game.version.libraries(platform).classpath;
        let jars = libraries.iter().map(|library| library.place(folder));
        // A server's version has only the loader's libraries.
        let own = match &game.server {
            Some(server) => server.classpath.clone(),
            None => vec![folder.client(&game.version.id)],
        };
        let mut classpath = OsString::new();
        for jar in jars.chain(own) {
            let jar = full(&jar)?;
            if contains(jar.as_os_str(), separator) {
                return Err(LaunchError::Separator { path: jar });
            }
            if !classpath.is_empty() {
                classpath.push(separator);
            }
            classpath.push(jar);
        }
        Ok(classpath)
    }
}

/// The arguments that are the user's to choose.
pub(crate) fn user_jvm(
    options: &JavaSpec,
    platform: &Platform,
    version: &VersionInfo,
) -> Vec<String> {
    let memory = options.memory.map(|memory| format!("-Xmx{}M", memory.0 >> 20));
    if let Some(arguments) = &options.arguments {
        return arguments.iter().cloned().chain(memory).collect();
    }
    let defaults = select(&version.arguments.default_user_jvm, platform, &[]);
    let sets_memory = |a: &&str| a.starts_with("-Xmx") || a.starts_with("-Xms");
    let kept = defaults.iter().filter(|a| memory.is_none() || !sets_memory(a));
    let mut arguments: Vec<String> = kept.map(|a| (*a).to_owned()).collect();
    arguments.extend(memory);
    if !arguments.iter().any(|a| a.starts_with("-Xmx")) {
        arguments.push(DEFAULT_MEMORY.to_owned());
    }
    arguments
}

/// The game runs in another folder.
fn full(path: &Path) -> Result<PathBuf, LaunchError> {
    absolute(path).map_err(error(path))
}

fn contains(text: &OsStr, part: &str) -> bool {
    // The separators are ASCII, which is the same in every encoding there is.
    text.as_encoded_bytes().windows(part.len()).any(|w| w == part.as_bytes())
}
