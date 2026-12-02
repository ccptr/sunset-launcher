// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;

/// Who is playing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub name: String,
    /// Of the Minecraft profile, without dashes.
    pub uuid: String,
    pub token: Token,
    /// The Xbox user's. Only for what the game reports to Mojang.
    pub xuid: Option<String>,
    pub client_id: Option<String>,
}

/// A Minecraft access token. Whoever has it can play as the user, so it's only
/// ever shown to the game.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The token itself, for the game and for Mojang's servers only.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(***)")
    }
}

impl Session {
    /// A placeholder, with which no server can be joined. Not in release builds
    /// (ARCHITECTURE.md, Offline).
    #[cfg(debug_assertions)]
    pub fn placeholder() -> Self {
        Self {
            name: "Player".to_owned(),
            uuid: "0".repeat(32),
            token: Token::new("0".to_owned()),
            xuid: None,
            client_id: None,
        }
    }
}
