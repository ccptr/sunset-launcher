// SPDX-License-Identifier: GPL-2.0-or-later
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use crate::template::Template;
use crate::{LaunchCtx, LaunchError, Session, Token};

/// A way to run the game. So far there is only Java.
pub trait Runtime {
    /// Makes sure everything the game needs is on disk.
    fn prepare(&self, ctx: &mut LaunchCtx) -> Result<Prepared, LaunchError>;
}

/// What can be started, once it's known who plays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub(crate) program: PathBuf,
    pub(crate) arguments: Vec<Template>,
    pub(crate) game_dir: PathBuf,
    pub(crate) server: bool,
}

impl Prepared {
    /// With `None` for a server, which plays as nobody. A client is given a
    /// session.
    pub fn command(&self, session: Option<&Session>) -> GameCommand {
        let nobody = nobody();
        let session = session.unwrap_or(&nobody);
        let fill = |argument: &Template| Argument {
            value: argument.fill(session),
            secret: argument.has_token(),
        };
        GameCommand {
            program: self.program.clone(),
            arguments: self.arguments.iter().map(fill).collect(),
            game_dir: self.game_dir.clone(),
            token: session.token.clone(),
            server: self.server,
        }
    }
}

/// The session of a server, which plays as nobody.
pub(crate) fn nobody() -> Session {
    Session {
        name: String::new(),
        uuid: String::new(),
        token: Token::new(String::new()),
        xuid: None,
        client_id: None,
    }
}

/// The process to spawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameCommand {
    pub(crate) program: PathBuf,
    arguments: Vec<Argument>,
    pub(crate) game_dir: PathBuf,
    pub(crate) token: Token,
    /// A server reads commands from its console.
    pub(crate) server: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Argument {
    value: OsString,
    secret: bool,
}

impl fmt::Debug for Argument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.secret {
            true => f.write_str("***"),
            false => self.value.fmt(f),
        }
    }
}

impl GameCommand {
    /// With the access token among them, so not for showing.
    pub fn arguments(&self) -> impl Iterator<Item = &OsString> {
        self.arguments.iter().map(|argument| &argument.value)
    }
}
