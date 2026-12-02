// SPDX-License-Identifier: GPL-2.0-or-later
//! Asking Mojang who a token is for, and whether they own the game.

use std::hash::{BuildHasher, RandomState};

use serde::Deserialize;
use sunset_net::{Client, Error};
use sunset_types::Token;

pub const SERVICES: &str = "https://api.minecraftservices.com";

/// Mojang's Minecraft services.
#[derive(Debug, Clone)]
pub struct Services {
    net: Client,
    base: String,
}

/// What Mojang says about a token's Minecraft profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Without dashes.
    pub id: String,
    pub name: String,
    pub owns_game: bool,
}

impl Services {
    pub fn new(net: Client) -> Self {
        Self::with_base(net, SERVICES)
    }

    pub fn with_base(net: Client, base: &str) -> Self {
        Self { net, base: base.trim_end_matches('/').to_owned() }
    }

    /// `None` if the Microsoft account has no Java Edition profile. The token
    /// is only sent, never kept or put in an error.
    pub fn check(&self, token: &Token) -> Result<Option<Check>, Error> {
        #[derive(Deserialize)]
        struct Profile {
            id: String,
            name: String,
        }
        let url = format!("{}/minecraft/profile", self.base);
        let profile: Profile = match self.net.get_authorized(&url, token.reveal()) {
            Err(e) if e.is_not_found() => return Ok(None),
            profile => profile?,
        };
        let (id, name) = (profile.id.replace('-', "").to_ascii_lowercase(), profile.name);
        Ok(Some(Check { id, name, owns_game: self.owns(token)? }))
    }

    /// As Prism decides it, with Game Pass's entitlement also counting.
    fn owns(&self, token: &Token) -> Result<bool, Error> {
        #[derive(Deserialize)]
        struct Entitlements {
            #[serde(default)]
            items: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            name: String,
        }
        let url = format!("{}/entitlements/license?requestId={}", self.base, request_id());
        let entitlements: Entitlements = self.net.get_authorized(&url, token.reveal())?;
        let owns =
            |item: &Item| matches!(item.name.as_str(), "product_minecraft" | "game_minecraft");
        Ok(entitlements.items.iter().any(owns))
    }
}

/// A random UUID, as Mojang's launcher sends.
fn request_id() -> String {
    let state = RandomState::new();
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&state.hash_one(0u8).to_le_bytes());
    bytes[8..].copy_from_slice(&state.hash_one(1u8).to_le_bytes());
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_random_uuids() {
        let (a, b) = (request_id(), request_id());
        assert_ne!(a, b);
        let groups: Vec<usize> = a.split('-').map(str::len).collect();
        assert_eq!(groups, [8, 4, 4, 4, 12]);
        assert_eq!(&a[14..15], "4");
    }
}
