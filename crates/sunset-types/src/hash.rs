// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::str::FromStr;

use crate::{ParseError, serde_as_string};

/// The SHA-512 of a file, which is also its name in the store. Written
/// `sha512:<hex>`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileHash([u8; 64]);

impl FileHash {
    pub const fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 64] {
        &self.0
    }

    /// The lowercase hex digest, without the `sha512:` prefix.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(hex: &str) -> Result<Self, ParseError> {
        let err = || ParseError::new("SHA-512 hash", hex);
        if hex.len() != 128 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err());
        }
        let mut out = [0; 64];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(|_| err())?;
        }
        Ok(Self(out))
    }
}

impl fmt::Display for FileHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha512:{}", self.to_hex())
    }
}

impl fmt::Debug for FileHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha512:{}…", &self.to_hex()[..8])
    }
}

impl FromStr for FileHash {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let hex = s.strip_prefix("sha512:");
        Self::from_hex(hex.ok_or_else(|| ParseError::new("SHA-512 hash", s))?)
    }
}

serde_as_string!(FileHash);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let hash = FileHash::from_bytes(std::array::from_fn(|i| i as u8 * 3));
        assert_eq!(hash.to_string().parse(), Ok(hash));
    }

    #[test]
    fn rejects_anything_else() {
        assert!("".parse::<FileHash>().is_err());
        assert!("sha512:ab".parse::<FileHash>().is_err());
        assert!("a".repeat(128).parse::<FileHash>().is_err(), "no prefix");
        assert!(format!("sha512:{}", "é".repeat(64)).parse::<FileHash>().is_err());
        assert!(format!("sha512:{}", "+1".repeat(64)).parse::<FileHash>().is_err());
    }
}
