// SPDX-License-Identifier: GPL-2.0-or-later
//! A server in a folder of its own, which runs without the launcher and without
//! a network: the jars it needs there, laid out as Mojang and Fabric lay them
//! out, and the scripts that start it.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf, absolute};

use sunset_mojang::{Platform, select};
use sunset_types::{JavaSpec, Number, Side};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::context::exists;
use crate::file::{error, has, write};
use crate::jvm::{NAME, SERVER_ONLY_CONSOLE, user_jvm};
use crate::runtime::nobody;
use crate::template::Template;
use crate::{Check, GameFiles, Java, LaunchCtx, LaunchError, Prepared};

/// Mojang's server jar, as Mojang serves it.
pub const SERVER_JAR: &str = "server.jar";
/// What Fabric's installer makes to start a server with the loader.
pub const FABRIC_JAR: &str = "fabric-server-launch.jar";
/// Which jar Fabric's server launcher starts.
pub const FABRIC_PROPERTIES: &str = "fabric-server-launcher.properties";
/// What a server's folder has of the launcher's when it's standalone, at its
/// top: the jars, what Mojang's unpacks itself into since 1.18, which the
/// loader's libraries join, and the start scripts.
pub const JARS: [&str; 7] =
    [SERVER_JAR, FABRIC_JAR, FABRIC_PROPERTIES, "libraries", "versions", "start.sh", "start.bat"];
/// Where what Mojang's jar unpacks goes, with the loader's libraries.
const UNPACKED: [&str; 2] = ["libraries", "versions"];
/// The newest Fabric Loader whose server launcher needs the libraries inside
/// its jar, as Fabric's installer says. Later ones name them in its manifest.
const LAST_SHADED: &str = "0.12.5";
/// What starts the loader's server launcher, if its jar doesn't say.
const FABRIC_LAUNCHER: &str = "net.fabricmc.loader.launch.server.FabricServerLauncher";
const MANIFEST: &str = "META-INF/MANIFEST.MF";
const SERVICES: &str = "META-INF/services/";
/// Longest manifest that is read.
const MAX_MANIFEST: u64 = 1 << 20;

/// What a server needs in a folder of its own, apart from Java and its own
/// files, and how it's started there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerFolder {
    /// What is copied there: from where, and to where in the folder, with `/`
    /// between folders.
    pub files: Vec<(PathBuf, String)>,
    /// What the launcher makes there: where, and what's in it.
    pub made: Vec<(String, Vec<u8>)>,
    /// What `java -jar` starts, in the folder.
    pub jar: String,
    /// The oldest Java that runs it.
    pub java: sunset_mojang::JavaVersion,
    /// What Java is given before the jar.
    pub jvm: Vec<String>,
    /// What the server is given.
    pub game: Vec<String>,
}

/// What [`ServerFolder::place`] found that wasn't as it should be, and replaced
/// unless it only reported.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Kept {
    pub damaged: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
}

impl GameFiles {
    /// What a server's folder needs, downloaded first if it isn't on disk:
    /// Mojang's server jar, and with Fabric, its server launcher and libraries,
    /// as Fabric's installer puts them there.
    pub fn server_folder(
        &self,
        options: &JavaSpec,
        ctx: &mut LaunchCtx,
    ) -> Result<ServerFolder, LaunchError> {
        if self.side != Side::Server {
            return Err(LaunchError::NotAServer);
        }
        let game = self.prepare(ctx)?;
        let version = &game.version;
        let mut files = vec![(self.folder.server(&version.id), SERVER_JAR.to_owned())];
        let mut made = Vec::new();
        let jar = match &self.profile {
            None => SERVER_JAR,
            Some(_) => {
                let loader = version
                    .libraries
                    .iter()
                    .find(|l| l.name.group == "net.fabricmc" && l.name.artifact == "fabric-loader");
                let loader = loader.ok_or(LaunchError::NoLoaderJar)?;
                let loader_jar = loader.downloads.artifact.as_ref();
                let loader_jar = loader_jar.ok_or(LaunchError::NoLoaderJar)?.place(&self.folder);
                let mut libraries = Vec::new();
                for library in version.libraries(&self.platform).classpath {
                    libraries
                        .push((library.place(&self.folder), format!("libraries/{}", library.path)));
                }
                // Some file systems don't tell cases apart.
                let mut seen = HashSet::new();
                libraries.retain(|(_, to)| seen.insert(to.to_lowercase()));
                let last_shaded = Number::parse_lenient(LAST_SHADED, &[]);
                let shaded = Number::parse_lenient(&loader.name.version, &[])
                    .is_some_and(|version| Some(version) <= last_shaded);
                let launcher = jar_main_class(&loader_jar)?;
                let launcher = launcher.unwrap_or_else(|| FABRIC_LAUNCHER.to_owned());
                let launch_jar = fabric_jar(&launcher, &version.main_class, &libraries, shaded)?;
                made.push((FABRIC_JAR.to_owned(), launch_jar));
                made.push((FABRIC_PROPERTIES.to_owned(), properties().into_bytes()));
                if !shaded {
                    files.extend(libraries);
                }
                FABRIC_JAR
            }
        };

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
            made,
            jar: jar.to_owned(),
            java: version.java_version.clone(),
            jvm,
            game: arguments,
        })
    }
}

impl ServerFolder {
    /// Puts it all into `folder`, with start scripts that say the server is
    /// `about`: what isn't there as it should be. A copied jar is compared with
    /// where it's from by its size, or if `check` reads all, all of it; what the
    /// launcher makes, by all of it. `fresh` is for jars of another version, or
    /// that nobody knows the version of: then what Mojang's jar unpacked, and
    /// the loader's files, are removed first, so that nothing of an older
    /// version is left. What is replaced is replaced whole. A
    /// [`Check::Report`] changes nothing, and only says what isn't as it should
    /// be.
    pub fn place(
        &self,
        folder: &Path,
        about: &str,
        fresh: bool,
        check: Check,
    ) -> Result<Kept, LaunchError> {
        let changes = check.changes();
        if fresh && changes {
            for name in UNPACKED {
                let path = folder.join(name);
                match fs::remove_dir_all(&path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(error(&path)(e)),
                    _ => {}
                }
            }
            for name in [FABRIC_JAR, FABRIC_PROPERTIES] {
                let path = folder.join(name);
                match fs::remove_file(&path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(error(&path)(e)),
                    _ => {}
                }
            }
        }
        let mut kept = Kept::default();
        let mut note = |to: &Path| match exists(to) {
            true => kept.damaged.push(to.to_owned()),
            false => kept.missing.push(to.to_owned()),
        };
        for (from, inside) in &self.files {
            let to = below(folder, inside);
            let size = fs::metadata(from).map_err(error(from))?.len();
            // A jar of the version is always the same size, and one of another
            // was removed above.
            let good = !fresh
                && fs::metadata(&to).is_ok_and(|f| f.is_file() && f.len() == size)
                && match check.reads_all() {
                    false => true,
                    true => {
                        has(File::open(from).map_err(error(from))?, &to).map_err(error(from))?
                    }
                };
            if good {
                continue;
            }
            note(&to);
            if changes {
                let file = File::open(from).map_err(error(from))?;
                write(file, size, &to).map_err(error(&to))?;
            }
        }
        let scripts = [
            ("start.sh".to_owned(), self.start_sh(about).into_bytes()),
            ("start.bat".to_owned(), self.start_bat(about)?.into_bytes()),
        ];
        for (inside, contents) in self.made.iter().chain(&scripts) {
            let to = below(folder, inside);
            if fs::read(&to).is_ok_and(|there| there == *contents) {
                continue;
            }
            note(&to);
            if changes {
                write(Cursor::new(contents), contents.len() as u64, &to).map_err(error(&to))?;
            }
        }
        if changes {
            executable(&folder.join("start.sh"))?;
        }
        Ok(kept)
    }

    /// Run by the launcher, as the scripts run it: in `folder`, where it was
    /// placed.
    pub fn prepared(
        &self,
        java: &Java,
        platform: &Platform,
        folder: &Path,
        ctx: &mut LaunchCtx,
    ) -> Result<Prepared, LaunchError> {
        let program = java.prepare(ctx, platform, &self.java)?;
        let full = |path: &Path| absolute(path).map_err(error(path));
        Ok(Prepared {
            program: full(&program)?,
            arguments: self.arguments().into_iter().map(Template::text).collect(),
            game_dir: full(folder)?,
            server: true,
        })
    }

    /// `start.sh`, for Linux, macOS and other Unix systems. `about` says what
    /// the server is.
    pub fn start_sh(&self, about: &str) -> String {
        let mut script = String::from("#!/bin/sh\n");
        for line in self.about(about) {
            script.push_str(&format!("# {line}\n"));
        }
        let arguments: Vec<String> = self.arguments().iter().map(|a| sh_quote(a)).collect();
        script.push_str("cd \"$(dirname \"$0\")\" || exit\n");
        script.push_str(&format!("exec \"${{JAVA:-java}}\" {} \"$@\"\n", arguments.join(" ")));
        script
    }

    /// `start.bat`, for Windows. Fails if an argument has what it can't give.
    pub fn start_bat(&self, about: &str) -> Result<String, LaunchError> {
        let mut lines = vec!["@echo off".to_owned()];
        lines.extend(self.about(about).into_iter().map(|line| format!("rem {line}")));
        let arguments: Result<Vec<String>, _> =
            self.arguments().iter().map(|a| bat_quote(a)).collect();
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
                self.java.major_version
            ),
            "What this is given goes to the server, after the rest.".to_owned(),
        ]
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments = self.jvm.clone();
        arguments.extend(["-jar".to_owned(), self.jar.clone()]);
        arguments.extend(self.game.iter().cloned());
        arguments
    }
}

fn below(folder: &Path, inside: &str) -> PathBuf {
    let mut path = folder.to_owned();
    path.extend(inside.split('/'));
    path
}

/// What Fabric's loader would write itself on the first start, if it weren't
/// there.
fn properties() -> String {
    format!("serverJar={SERVER_JAR}\n")
}

/// The class a jar's manifest says to start, if it says.
fn jar_main_class(jar: &Path) -> Result<Option<String>, LaunchError> {
    let bad = |problem: String| LaunchError::Server { jar: jar.to_owned(), problem };
    let file = File::open(jar).map_err(error(jar))?;
    let mut zip = ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
    let entry = match zip.by_name(MANIFEST) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(bad(e.to_string())),
    };
    let mut manifest = String::new();
    entry.take(MAX_MANIFEST).read_to_string(&mut manifest).map_err(|e| bad(e.to_string()))?;
    let main = manifest.lines().find_map(|line| line.strip_prefix("Main-Class:"));
    Ok(main.map(str::trim).filter(|main| !main.is_empty()).map(str::to_owned))
}

/// `fabric-server-launch.jar`, as Fabric's installer makes it: a manifest that
/// starts `launcher`, and properties that tell it to start `main`. The
/// libraries are named in its manifest, or with `shaded`, are inside it: their
/// files, the first of each name, with what they list in `META-INF/services/`
/// put together, and without signatures, which no longer fit.
fn fabric_jar(
    launcher: &str,
    main: &str,
    libraries: &[(PathBuf, String)],
    shaded: bool,
) -> Result<Vec<u8>, LaunchError> {
    let to = Path::new(FABRIC_JAR);
    let bad = |source: zip::result::ZipError| LaunchError::File {
        path: to.to_owned(),
        source: io::Error::other(source),
    };
    // The same each time, so that it's only written again when it changes.
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(DateTime::default());
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut manifest = String::from("Manifest-Version: 1.0\r\n");
    manifest.push_str(&manifest_line("Main-Class", launcher));
    if !shaded {
        let paths: Vec<&str> = libraries.iter().map(|(_, to)| to.as_str()).collect();
        manifest.push_str(&manifest_line("Class-Path", &paths.join(" ")));
    }
    manifest.push_str("\r\n");
    zip.start_file(MANIFEST, options).map_err(bad)?;
    zip.write_all(manifest.as_bytes()).map_err(error(to))?;
    let properties = "fabric-server-launch.properties";
    zip.start_file(properties, options).map_err(bad)?;
    zip.write_all(format!("launch.mainClass={main}\n").as_bytes()).map_err(error(to))?;

    if shaded {
        let mut added: HashSet<String> = [MANIFEST, properties].map(str::to_owned).into();
        // By name, in the order they are first seen.
        let mut services: Vec<(String, Vec<String>)> = Vec::new();
        let mut service_of: HashMap<String, usize> = HashMap::new();
        for (from, _) in libraries {
            let bad = |problem: String| LaunchError::Server { jar: from.clone(), problem };
            let file = File::open(from).map_err(error(from))?;
            let mut library = ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
            for i in 0..library.len() {
                let entry = library.by_index_raw(i).map_err(|e| bad(e.to_string()))?;
                if entry.is_dir() {
                    continue;
                }
                let name = entry.name().map_err(|e| bad(e.to_string()))?.into_owned();
                let service = name
                    .strip_prefix(SERVICES)
                    .filter(|rest| !rest.is_empty() && !rest.contains('/'));
                if service.is_some() {
                    drop(entry);
                    let mut entry = library.by_index(i).map_err(|e| bad(e.to_string()))?;
                    let mut text = String::new();
                    entry.read_to_string(&mut text).map_err(|e| bad(e.to_string()))?;
                    let index = *service_of.entry(name.clone()).or_insert_with(|| {
                        services.push((name.clone(), Vec::new()));
                        services.len() - 1
                    });
                    let lines = &mut services[index].1;
                    for line in text.lines() {
                        let line = line.split('#').next().unwrap_or_default().trim();
                        if !line.is_empty() && !lines.iter().any(|l| l == line) {
                            lines.push(line.to_owned());
                        }
                    }
                } else if is_signature(&name) || !added.insert(name) {
                    // A signature, or the first library's file of that name is in.
                } else {
                    // As it is in the library, without unpacking it.
                    zip.raw_copy_file(entry).map_err(bad_copy(from))?;
                }
            }
        }
        for (name, lines) in services {
            // Some only had comments.
            if lines.is_empty() {
                continue;
            }
            zip.start_file(name, options).map_err(bad)?;
            for line in lines {
                zip.write_all(format!("{line}\n").as_bytes()).map_err(error(to))?;
            }
        }
    }
    Ok(zip.finish().map_err(bad)?.into_inner())
}

fn bad_copy(from: &Path) -> impl FnOnce(zip::result::ZipError) -> LaunchError {
    let jar = from.to_owned();
    |e| LaunchError::Server { jar, problem: e.to_string() }
}

/// `META-INF/<name>.SF` and the like.
fn is_signature(name: &str) -> bool {
    let Some(file) = name.strip_prefix("META-INF/").filter(|file| !file.contains('/')) else {
        return false;
    };
    let extension = file.rsplit_once('.').map(|(_, extension)| extension);
    matches!(extension, Some("SF" | "DSA" | "RSA" | "EC"))
}

/// A manifest's `name: value`, in lines of at most 72 bytes, as Java writes
/// them and wants them: the ones after the first begin with a space.
fn manifest_line(name: &str, value: &str) -> String {
    let line = format!("{name}: {value}");
    let mut out = String::new();
    let mut rest = line.as_str();
    let mut room = 72;
    while !rest.is_empty() {
        let mut end = rest.len().min(room);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&rest[..end]);
        out.push_str("\r\n");
        rest = &rest[end..];
        room = 71;
    }
    out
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

#[cfg(unix)]
fn executable(path: &Path) -> Result<(), LaunchError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(error(path))
}

#[cfg(not(unix))]
fn executable(_: &Path) -> Result<(), LaunchError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(jvm: &[&str]) -> ServerFolder {
        ServerFolder {
            files: vec![("/x/server.jar".into(), SERVER_JAR.into())],
            made: Vec::new(),
            jar: FABRIC_JAR.into(),
            java: sunset_mojang::JavaVersion {
                component: "java-runtime-epsilon".parse().unwrap(),
                major_version: 25,
            },
            jvm: jvm.iter().map(|a| (*a).to_owned()).collect(),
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
            exec \"${JAVA:-java}\" -Xmx4G '-Dname=it'\\''s here' -jar \
            fabric-server-launch.jar nogui \"$@\"\n";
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
            \"%JAVA%\" -Xmx4G \"-Dpath=C:\\a b\\\\\" -D100%% -jar \
            fabric-server-launch.jar nogui %*\r\n";
        assert_eq!(script.unwrap(), expected);
        let error = folder(&["-Da=\"b\""]).start_bat("Minecraft 26.1").unwrap_err();
        assert!(matches!(error, LaunchError::Unquotable(a) if a == "-Da=\"b\""));
    }

    #[test]
    fn manifest_lines_are_short() {
        let value = "libraries/org/ow2/asm/asm/9.10.1/asm-9.10.1.jar libraries/net/fabricmc/x.jar";
        let lines = manifest_line("Class-Path", value);
        assert!(lines.split("\r\n").all(|line| line.len() <= 72));
        let joined: String = lines
            .split("\r\n")
            .enumerate()
            .map(|(i, line)| if i == 0 { line } else { line.strip_prefix(' ').unwrap_or(line) })
            .collect();
        assert_eq!(joined, format!("Class-Path: {value}"));
    }

    fn jar(path: &Path, files: &[(&str, &str)]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, contents) in files {
            match name.strip_suffix('/') {
                Some(_) => zip.add_directory(*name, SimpleFileOptions::default()).unwrap(),
                None => {
                    zip.start_file(*name, SimpleFileOptions::default()).unwrap();
                    zip.write_all(contents.as_bytes()).unwrap();
                }
            }
        }
        zip.finish().unwrap();
    }

    fn read(zip: &mut ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
        let mut text = String::new();
        zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn libraries_go_in_or_are_named() {
        let dir = std::env::temp_dir().join(format!("sunset-fabric-jar-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.jar"), dir.join("b.jar"));
        jar(
            &a,
            &[
                ("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\r\n"),
                ("META-INF/A.SF", "signed"),
                ("META-INF/services/x.Y", "one # first\n# nothing\ntwo\n"),
                ("net/", ""),
                ("net/A.class", "a"),
                ("same.txt", "from a"),
            ],
        );
        jar(
            &b,
            &[
                ("META-INF/services/x.Y", "two\nthree\n"),
                ("META-INF/services/x.Z", "# only a comment\n"),
                ("net/B.class", "b"),
                ("same.txt", "from b"),
            ],
        );
        let libraries =
            vec![(a.clone(), "libraries/a/a.jar".to_owned()), (b, "libraries/b/b.jar".to_owned())];

        let named = fabric_jar("f.Launcher", "f.Knot", &libraries, false).unwrap();
        let mut named = ZipArchive::new(Cursor::new(named)).unwrap();
        assert_eq!(named.len(), 2);
        let manifest = read(&mut named, MANIFEST);
        assert_eq!(
            manifest,
            "Manifest-Version: 1.0\r\nMain-Class: f.Launcher\r\n\
             Class-Path: libraries/a/a.jar libraries/b/b.jar\r\n\r\n"
        );
        assert_eq!(
            read(&mut named, "fabric-server-launch.properties"),
            "launch.mainClass=f.Knot\n"
        );

        let shaded = fabric_jar("f.Launcher", "f.Knot", &libraries, true).unwrap();
        let again = fabric_jar("f.Launcher", "f.Knot", &libraries, true).unwrap();
        assert_eq!(shaded, again, "the same each time");
        let mut shaded = ZipArchive::new(Cursor::new(shaded)).unwrap();
        let mut names: Vec<String> =
            shaded.file_names().map(|name| name.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(
            names,
            [
                MANIFEST,
                "META-INF/services/x.Y",
                "fabric-server-launch.properties",
                "net/A.class",
                "net/B.class",
                "same.txt",
            ]
        );
        assert!(!read(&mut shaded, MANIFEST).contains("Class-Path"));
        assert_eq!(read(&mut shaded, "META-INF/services/x.Y"), "one\ntwo\nthree\n");
        assert_eq!(read(&mut shaded, "same.txt"), "from a");
        assert_eq!(jar_main_class(&a).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
