// SPDX-License-Identifier: GPL-2.0-or-later
//! Arguments with `${…}` in them.

use std::ffi::{OsStr, OsString};

use crate::Session;

/// An argument whose gaps the session fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template(Vec<Piece>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Text(OsString),
    Session(Field),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Uuid,
    Token,
    Xuid,
    ClientId,
    UserType,
}

impl Field {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "auth_player_name" => Self::Name,
            "auth_uuid" => Self::Uuid,
            "auth_access_token" => Self::Token,
            "auth_xuid" => Self::Xuid,
            "clientid" => Self::ClientId,
            "user_type" => Self::UserType,
            _ => return None,
        })
    }

    fn of(self, session: &Session) -> &str {
        match self {
            Self::Name => &session.name,
            Self::Uuid => &session.uuid,
            Self::Token => session.token.reveal(),
            Self::Xuid => session.xuid.as_deref().unwrap_or_default(),
            Self::ClientId => session.client_id.as_deref().unwrap_or_default(),
            Self::UserType => "msa",
        }
    }
}

impl Template {
    pub fn text(text: impl Into<OsString>) -> Self {
        Self(vec![Piece::Text(text.into())])
    }

    /// Fills in what `value` knows, and leaves what nothing knows as it is. What
    /// has been filled in isn't looked at again.
    pub fn new<'a>(argument: &str, value: impl Fn(&str) -> Option<&'a OsStr>) -> Self {
        let mut pieces = Vec::new();
        let mut text = OsString::new();
        let mut rest = argument;
        while let Some((before, after)) = rest.split_once("${") {
            text.push(before);
            let Some((name, after)) = after.split_once('}') else {
                rest = &rest[before.len()..];
                break;
            };
            match (value(name), Field::named(name)) {
                (Some(value), _) => text.push(value),
                (None, Some(field)) => {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                    pieces.push(Piece::Session(field));
                }
                (None, None) => text.push(format!("${{{name}}}")),
            }
            rest = after;
        }
        text.push(rest);
        pieces.push(Piece::Text(text));
        pieces.retain(|piece| !matches!(piece, Piece::Text(text) if text.is_empty()));
        Self(pieces)
    }

    pub fn fill(&self, session: &Session) -> OsString {
        let mut filled = OsString::new();
        for piece in &self.0 {
            match piece {
                Piece::Text(text) => filled.push(text),
                Piece::Session(field) => filled.push(field.of(session)),
            }
        }
        filled
    }

    pub fn has_token(&self) -> bool {
        self.0.contains(&Piece::Session(Field::Token))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Token;

    #[test]
    fn filling_in() {
        let session = Session {
            name: "${a}".into(),
            uuid: String::new(),
            token: Token::new(String::new()),
            xuid: None,
            client_id: None,
        };
        let value = |name: &str| match name {
            "a" => Some(OsStr::new("${b}")),
            "b" => Some(OsStr::new("B")),
            _ => None,
        };
        for (argument, filled) in [
            ("", ""),
            ("x", "x"),
            ("${b}", "B"),
            ("-Da=${b}/${b}.", "-Da=B/B."),
            ("${a}", "${b}"),
            ("<${auth_player_name}>", "<${a}>"),
            ("${unknown} ${b}", "${unknown} B"),
            ("${b} ${unfinished", "B ${unfinished"),
            ("$b {b} ${}", "$b {b} ${}"),
            ("[${auth_xuid}]", "[]"),
        ] {
            let template = Template::new(argument, value);
            assert_eq!(template.fill(&session), filled, "{argument}");
        }
        assert_eq!(Template::text("${b}").fill(&session), "${b}");
    }

    #[test]
    fn knowing_what_has_the_token() {
        let has = |argument| Template::new(argument, |_| None).has_token();
        assert!(has("token:${auth_access_token}"));
        assert!(!has("${auth_uuid}"));
    }
}
