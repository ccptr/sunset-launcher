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
        to_hex(&self.0)
    }

    pub fn from_hex(hex: &str) -> Result<Self, ParseError> {
        from_hex(hex).map(Self).ok_or_else(|| ParseError::new("SHA-512 hash", hex))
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

/// A SHA-1, which is all that Mojang and CurseForge give. Written in hex.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sha1Hash([u8; 20]);

impl Sha1Hash {
    pub const fn from_bytes(bytes: [u8; 20]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }
}

impl fmt::Display for Sha1Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&to_hex(&self.0))
    }
}

impl fmt::Debug for Sha1Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha1:{self}")
    }
}

impl FromStr for Sha1Hash {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        from_hex(s).map(Self).ok_or_else(|| ParseError::new("SHA-1 hash", s))
    }
}

serde_as_string!(Sha1Hash);

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    if hex.len() != N * 2 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let hash = FileHash::from_bytes(std::array::from_fn(|i| i as u8 * 3));
        assert_eq!(hash.to_string().parse(), Ok(hash));
    }

    #[test]
    fn sha1() {
        let hex = "b62ca8ec10d07e6bf5ac8dae0c8c1d2e6a1e3356";
        assert_eq!(hex.parse::<Sha1Hash>().unwrap().to_string(), hex);
        for bad in ["", &hex[1..], &"+1".repeat(20), &"é".repeat(20)] {
            assert!(bad.parse::<Sha1Hash>().is_err(), "{bad:?}");
        }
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
