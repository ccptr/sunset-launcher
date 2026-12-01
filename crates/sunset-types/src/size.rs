// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::str::FromStr;

use crate::{ParseError, serde_as_string};

/// A number of bytes, written like `20 GiB`, `1.5 GB` or `4096 B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ByteSize(pub u64);

const UNITS: [(&str, u64); 9] = [
    ("TiB", 1 << 40),
    ("TB", 1_000_000_000_000),
    ("GiB", 1 << 30),
    ("GB", 1_000_000_000),
    ("MiB", 1 << 20),
    ("MB", 1_000_000),
    ("KiB", 1 << 10),
    ("KB", 1000),
    ("B", 1),
];

impl fmt::Display for ByteSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fits = |(_, size): &(&str, u64)| self.0 != 0 && self.0.is_multiple_of(*size);
        let (unit, size) = UNITS.into_iter().find(fits).unwrap_or(("B", 1));
        write!(f, "{} {unit}", self.0 / size)
    }
}

impl FromStr for ByteSize {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let error = || ParseError::new("size", s);
        let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).ok_or_else(error)?;
        let (number, unit) = (&s[..end], s[end..].trim_start());
        let same = |(name, _): &(&str, u64)| name.eq_ignore_ascii_case(unit);
        let (_, size) = UNITS.into_iter().find(same).ok_or_else(error)?;
        let bytes = match number.parse::<u64>() {
            Ok(whole) => whole.checked_mul(size),
            Err(_) => {
                let bytes = number.parse::<f64>().map_err(|_| error())? * size as f64;
                (bytes < u64::MAX as f64).then_some(bytes as u64)
            }
        };
        bytes.map(Self).ok_or_else(error)
    }
}

serde_as_string!(ByteSize);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let size = |s: &str| s.parse::<ByteSize>().ok().map(|s| s.0);
        assert_eq!(size("20 GiB"), Some(20 << 30));
        assert_eq!(size("1.5gb"), Some(1_500_000_000));
        assert_eq!(size("0 B"), Some(0));
        for bad in ["", "20", "GiB", "-1 GB", "1 parsec", "1.2.3 GB", "99999999999 TiB", ". B"] {
            assert_eq!(size(bad), None, "{bad}");
        }
    }

    #[test]
    fn written_as_they_are_read() {
        for bytes in [0, 1, 1023, 1024, 1000, 20 << 30, 1_500_000_000, u64::MAX] {
            let text = ByteSize(bytes).to_string();
            assert_eq!(text.parse(), Ok(ByteSize(bytes)), "{text}");
        }
        assert_eq!(ByteSize(20 << 30).to_string(), "20 GiB");
    }
}
