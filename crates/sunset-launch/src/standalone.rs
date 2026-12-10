// SPDX-License-Identifier: GPL-2.0-or-later
//! A server in a folder of its own, which runs without the launcher and without
//! a network: the files it needs there, and the scripts that start it.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use sunset_mojang::select;
use sunset_types::{JavaSpec, Side};

use crate::jvm::{NAME, SERVER_ONLY_CONSOLE, user_jvm};
use crate::runtime::nobody;
use crate::template::Template;
use crate::{GameFiles, LaunchCtx, LaunchError};

/// What a server needs in a folder of its own, apart from Java and its own
/// files, and how it's started there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFolder {
    /// What is copied there: from where, and to where in the folder, with `/`
    /// between folders. They are its classpath, in that order.
    pub files: Vec<(PathBuf, String)>,
    /// The oldest Java that runs it.
    pub java: u32,
    /// What Java is given before the classpath.
    pub jvm: Vec<String>,
    pub main_class: String,
    /// What the server is given.
    pub game: Vec<String>,
}

impl GameFiles {
    /// What a server's folder needs, downloaded first if it isn't on disk. The
    /// layout is the one a server since 1.18 unpacks itself into: `libraries/`
    /// and `versions/`, which the loader's libraries join.
    pub fn server_folder(
        &self,
        options: &JavaSpec,
        ctx: &mut LaunchCtx,
    ) -> Result<ServerFolder, LaunchError> {
        if self.side != Side::Server {
            return Err(LaunchError::NotAServer);
        }
        let game = self.prepare(ctx)?;
        let server = game.server.as_ref().ok_or(LaunchError::NotAServer)?;
        let version = &game.version;
        let mut files = Vec::new();
        for library in version.libraries(&self.platform).classpath {
            files.push((library.place(&self.folder), format!("libraries/{}", library.path)));
        }
        let unbundled = self.folder.unbundled(&version.id);
        for jar in &server.classpath {
            let to = match jar.strip_prefix(&unbundled) {
                Ok(inside) => slashes(inside),
                // Before 1.18 it's the server jar, which has everything in it.
                Err(_) => format!("versions/{0}/server-{0}.jar", version.id),
            };
            files.push((jar.clone(), to));
        }
        // A library may be the loader's and the server's, and some file systems
        // don't tell cases apart.
        let mut seen = HashSet::new();
        files.retain(|(_, to)| seen.insert(to.to_lowercase()));

        let values = [
            ("version_name", version.id.as_str()),
            ("version_type", &version.kind),
            ("game_directory", "."),
            ("launcher_name", NAME),
            ("launcher_version", env!("CARGO_PKG_VERSION")),
        ];
        let value =
            |name: &str| values.iter().find(|(n, _)| *n == name).map(|(_, v)| OsStr::new(*v));
        let nobody = nobody();
        let fill = |argument: &str| {
            Template::new(argument, value).fill(&nobody).to_string_lossy().into_owned()
        };
        let platform = &self.platform;
        let mut jvm = user_jvm(options, platform, version);
        jvm.extend(select(&version.arguments.jvm, platform, &[]).into_iter().map(fill));
        let mut arguments: Vec<String> =
            select(&version.arguments.game, platform, &[]).into_iter().map(fill).collect();
        arguments.push(SERVER_ONLY_CONSOLE.to_owned());
        Ok(ServerFolder {
            files,
            java: version.java_version.major_version,
            jvm,
            main_class: version.main_class.clone(),
            game: arguments,
        })
    }
}

impl ServerFolder {
    /// `start.sh`, for Linux, macOS and other Unix systems. `about` says what
    /// the server is.
    pub fn start_sh(&self, about: &str) -> String {
        let mut script = String::from("#!/bin/sh\n");
        for line in self.about(about) {
            script.push_str(&format!("# {line}\n"));
        }
        let arguments: Vec<String> = self.arguments(":").iter().map(|a| sh_quote(a)).collect();
        script.push_str("cd \"$(dirname \"$0\")\" || exit\n");
        script.push_str(&format!("exec \"${{JAVA:-java}}\" {} \"$@\"\n", arguments.join(" ")));
        script
    }

    /// `start.bat`, for Windows. Fails if an argument has what it can't give.
    pub fn start_bat(&self, about: &str) -> Result<String, LaunchError> {
        let mut lines = vec!["@echo off".to_owned()];
        lines.extend(self.about(about).into_iter().map(|line| format!("rem {line}")));
        let arguments: Result<Vec<String>, _> =
            self.arguments(";").iter().map(|a| bat_quote(a)).collect();
        lines.push("cd /d \"%~dp0\"".to_owned());
        lines.push("if not defined JAVA set JAVA=java".to_owned());
        lines.push(format!("\"%JAVA%\" {} %*", arguments?.join(" ")));
        Ok(lines.iter().map(|line| format!("{line}\r\n")).collect())
    }

    fn about(&self, about: &str) -> [String; 3] {
        // A line break would end the comment.
        let about = about.replace(['\r', '\n'], " ");
        [
            format!("{about}, made by Sunset Launcher."),
            format!(
                "It needs Java {} or newer: the java on the PATH, or the one JAVA names.",
                self.java
            ),
            "What this is given goes to the server, after the rest.".to_owned(),
        ]
    }

    /// For Java, with `separator` in the classpath.
    fn arguments(&self, separator: &str) -> Vec<String> {
        let classpath: Vec<&str> = self.files.iter().map(|(_, to)| to.as_str()).collect();
        let mut arguments = self.jvm.clone();
        arguments.extend(["-cp".to_owned(), classpath.join(separator)]);
        arguments.push(self.main_class.clone());
        arguments.extend(self.game.iter().cloned());
        arguments
    }
}

/// With `/`, whatever the system has.
fn slashes(path: &Path) -> String {
    let parts = path.components().filter_map(|part| match part {
        Component::Normal(part) => Some(part.to_string_lossy()),
        _ => None,
    });
    parts.collect::<Vec<_>>().join("/")
}

fn sh_quote(argument: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.,:/=+@%".contains(c);
    match !argument.is_empty() && argument.chars().all(plain) {
        true => argument.to_owned(),
        false => format!("'{}'", argument.replace('\'', r"'\''")),
    }
}

/// As `cmd` passes it on, and Java on Windows reads it.
fn bat_quote(argument: &str) -> Result<String, LaunchError> {
    if argument.contains(['"', '\r', '\n']) {
        return Err(LaunchError::Unquotable(argument.to_owned()));
    }
    // `cmd` fills in `%…%` in quotes too.
    let escaped = argument.replace('%', "%%");
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.,:;/\\=+@%".contains(c);
    if !argument.is_empty() && argument.chars().all(plain) {
        return Ok(escaped);
    }
    // Backslashes before the closing quote would make it part of the argument.
    let trailing = escaped.len() - escaped.trim_end_matches('\\').len();
    Ok(format!("\"{escaped}{}\"", "\\".repeat(trailing)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(jvm: &[&str]) -> ServerFolder {
        ServerFolder {
            files: vec![
                ("/x/loader.jar".into(), "libraries/net/loader.jar".into()),
                ("/x/server.jar".into(), "versions/26.1/server-26.1.jar".into()),
            ],
            java: 25,
            jvm: jvm.iter().map(|a| (*a).to_owned()).collect(),
            main_class: "net.Main".into(),
            game: vec!["nogui".into()],
        }
    }

    #[test]
    fn a_shell_script() {
        let script =
            folder(&["-Xmx4G", "-Dname=it's here"]).start_sh("Minecraft 26.1\nas a server");
        let expected = "#!/bin/sh\n\
            # Minecraft 26.1 as a server, made by Sunset Launcher.\n\
            # It needs Java 25 or newer: the java on the PATH, or the one JAVA names.\n\
            # What this is given goes to the server, after the rest.\n\
            cd \"$(dirname \"$0\")\" || exit\n\
            exec \"${JAVA:-java}\" -Xmx4G '-Dname=it'\\''s here' -cp \
            libraries/net/loader.jar:versions/26.1/server-26.1.jar net.Main nogui \"$@\"\n";
        assert_eq!(script, expected);
    }

    #[test]
    fn a_batch_file() {
        let script = folder(&["-Xmx4G", "-Dpath=C:\\a b\\", "-D100%"]).start_bat("Minecraft 26.1");
        let expected = "@echo off\r\n\
            rem Minecraft 26.1, made by Sunset Launcher.\r\n\
            rem It needs Java 25 or newer: the java on the PATH, or the one JAVA names.\r\n\
            rem What this is given goes to the server, after the rest.\r\n\
            cd /d \"%~dp0\"\r\n\
            if not defined JAVA set JAVA=java\r\n\
            \"%JAVA%\" -Xmx4G \"-Dpath=C:\\a b\\\\\" -D100%% -cp \
            libraries/net/loader.jar;versions/26.1/server-26.1.jar net.Main nogui %*\r\n";
        assert_eq!(script.unwrap(), expected);
        let error = folder(&["-Da=\"b\""]).start_bat("Minecraft 26.1").unwrap_err();
        assert!(matches!(error, LaunchError::Unquotable(a) if a == "-Da=\"b\""));
    }
}
