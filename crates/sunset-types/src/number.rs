// SPDX-License-Identifier: GPL-2.0-or-later
//! Lenient version numbers. Platforms allow any string ("3.2.1",
//! "v3.2-beta", "mc1.21.1-0.6.0-fabric", "Release 7").

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::{GameVersionId, ParseError, serde_as_string};

/// The numeric part of a version string. `3.4` and `3.4.0` are equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Number(Vec<u64>);

impl Number {
    /// The first `\d+(\.\d+)*` run. A run that is one of the Minecraft
    /// versions the file targets is skipped if there is any other, so
    /// `mc1.21.1-0.6.0-fabric` reads as 0.6.0.
    pub fn parse_lenient(s: &str, targets: &[GameVersionId]) -> Option<Self> {
        let runs: Vec<&str> = s
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .map(|run| run.trim_matches('.'))
            .filter(|run| !run.is_empty())
            .collect();
        let is_target = |run: &str| targets.iter().any(|t| t.as_str() == run);
        let run = runs.iter().find(|run| !is_target(run)).or(runs.first())?;
        let mut parts: Vec<u64> = run
            .split('.')
            .take_while(|part| !part.is_empty())
            .map(|part| part.parse().ok())
            .collect::<Option<_>>()?;
        while parts.len() > 1 && parts.last() == Some(&0) {
            parts.pop();
        }
        Some(Self(parts))
    }

    fn part(&self, i: usize) -> u64 {
        self.0.get(i).copied().unwrap_or(0)
    }
}

impl Ord for Number {
    fn cmp(&self, other: &Self) -> Ordering {
        // Trailing zeros are trimmed, so comparing the parts in order is enough.
        self.0.cmp(&other.0)
    }
}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `3.x`, `3.4.x` or one number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NumberRange {
    Prefix(Vec<u64>),
    Exact(Vec<u64>),
}

impl NumberRange {
    pub fn contains(&self, number: &Number) -> bool {
        let starts_with =
            |parts: &[u64]| parts.iter().enumerate().all(|(i, p)| number.part(i) == *p);
        match self {
            Self::Prefix(parts) => starts_with(parts),
            Self::Exact(parts) => starts_with(parts) && number.0.len() <= parts.len(),
        }
    }
}

impl FromStr for NumberRange {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let parts = |s: &str| s.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u64>>>();
        match s.strip_suffix(".x") {
            Some(prefix) => parts(prefix).map(Self::Prefix),
            None => parts(s).map(Self::Exact),
        }
        .ok_or_else(|| ParseError::new("version range", s))
    }
}

impl fmt::Display for NumberRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::Prefix(parts) | Self::Exact(parts)) = self;
        let parts: Vec<String> = parts.iter().map(u64::to_string).collect();
        f.write_str(&parts.join("."))?;
        if matches!(self, Self::Prefix(_)) { f.write_str(".x") } else { Ok(()) }
    }
}

serde_as_string!(NumberRange);

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str) -> Number {
        Number::parse_lenient(s, &[]).unwrap()
    }

    #[test]
    fn lenient() {
        for (s, expected) in
            [("3.2.1", "3.2.1"), ("v3.2-beta", "3.2"), ("Release 7", "7"), ("1.0.", "1")]
        {
            assert_eq!(num(s), num(expected), "{s}");
        }
        assert_eq!(Number::parse_lenient("Autumn Update", &[]), None);
        assert_eq!(Number::parse_lenient("", &[]), None);
        assert_eq!(Number::parse_lenient("...", &[]), None);
        assert_eq!(Number::parse_lenient("99999999999999999999999", &[]), None);
    }

    #[test]
    fn skips_the_minecraft_version() {
        let targets = ["1.21.1".into()];
        let parse = |s| Number::parse_lenient(s, &targets).unwrap();
        assert_eq!(parse("mc1.21.1-0.6.0-fabric"), num("0.6.0"));
        assert_eq!(parse("0.6.0+mc1.21.1"), num("0.6.0"));
        assert_eq!(parse("1.21.1"), num("1.21.1"), "the only number there is");
    }

    #[test]
    fn order_and_ranges() {
        assert!(num("3.10") > num("3.9.9"));
        assert_eq!(num("3.4"), num("3.4.0"));
        let range = |s: &str| s.parse::<NumberRange>().unwrap();
        assert!(range("3.x").contains(&num("3.4.1")));
        assert!(range("3.0.x").contains(&num("3")));
        assert!(!range("3.x").contains(&num("30.1")));
        assert!(range("3.4").contains(&num("3.4.0")));
        assert!(!range("3.4").contains(&num("3.4.1")));
        assert_eq!(range("3.4.x").to_string(), "3.4.x");
        assert!("x".parse::<NumberRange>().is_err());
    }
}
