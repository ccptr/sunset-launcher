// SPDX-License-Identifier: GPL-2.0-or-later
//! Fabric's version predicates (`>=0.8.0 <0.9`, `~1.21`, `26.1.x`), evaluated
//! the way Fabric Loader does. Versions may have any number of components.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::{ParseError, serde_as_string};

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    parts: Vec<u64>,
    /// Empty (as in `1.21-`) sorts before every other pre-release.
    pre: Option<String>,
}

impl SemVer {
    fn parse(s: &str) -> Option<Self> {
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_owned())),
            None => (s, None),
        };
        let parts = core.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>()?;
        Some(Self { parts, pre })
    }

    fn part(&self, i: usize) -> u64 {
        self.parts.get(i).copied().unwrap_or(0)
    }

    fn same_parts(&self, other: &Self, n: usize) -> bool {
        (0..n).all(|i| self.part(i) == other.part(i))
    }
}

fn cmp_pre(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let ord = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, _) => Ordering::Less,
            (_, None) => Ordering::Greater,
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) if !y.is_empty() => Ordering::Less,
                (Err(_), Ok(_)) if !x.is_empty() => Ordering::Greater,
                _ => x.cmp(y),
            },
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.parts.len().max(other.parts.len());
        let parts = (0..n).map(|i| self.part(i)).cmp((0..n).map(|i| other.part(i)));
        parts.then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => cmp_pre(a, b),
        })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Ge,
    Le,
    Gt,
    Lt,
    Eq,
    SameMinor,
    SameMajor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Term {
    Any,
    Compare(Op, SemVer),
    /// `1.21.x`
    Prefix(Vec<u64>),
    /// Not semver, so it can only be equal.
    Literal(String),
}

impl Term {
    fn parse(s: &str) -> Option<Self> {
        if s == "*" {
            return Some(Self::Any);
        }
        let ops = [
            (">=", Op::Ge),
            ("<=", Op::Le),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("=", Op::Eq),
            ("~", Op::SameMinor),
            ("^", Op::SameMajor),
        ];
        let found = ops.iter().find_map(|(p, op)| Some((*op, s.strip_prefix(p)?)));
        let (op, version) = found.unwrap_or((Op::Eq, s));
        let is_wild = |p: &str| matches!(p, "x" | "X" | "*");
        if op == Op::Eq && version.split('.').any(is_wild) {
            let parts: Vec<&str> = version.split('.').collect();
            let fixed = parts.iter().position(|p| is_wild(p))?;
            if !parts[fixed..].iter().all(|p| is_wild(p)) {
                return None;
            }
            let prefix = parts[..fixed].iter().map(|p| p.parse().ok()).collect::<Option<_>>()?;
            return Some(Self::Prefix(prefix));
        }
        match SemVer::parse(version) {
            Some(version) => Some(Self::Compare(op, version)),
            None if op == Op::Eq && !version.is_empty() => Some(Self::Literal(version.to_owned())),
            None => None,
        }
    }

    fn matches(&self, raw: &str, version: Option<&SemVer>) -> bool {
        match (self, version) {
            (Self::Any, _) => true,
            (Self::Literal(s), _) => s == raw,
            (_, None) => false,
            (Self::Prefix(prefix), Some(v)) => {
                prefix.iter().enumerate().all(|(i, p)| v.part(i) == *p)
            }
            (Self::Compare(op, b), Some(a)) => match op {
                Op::Ge => a >= b,
                Op::Le => a <= b,
                Op::Gt => a > b,
                Op::Lt => a < b,
                Op::Eq => a.cmp(b) == Ordering::Equal,
                Op::SameMinor => a >= b && a.same_parts(b, 2),
                Op::SameMajor => a >= b && a.same_parts(b, 1),
            },
        }
    }
}

/// Alternatives (separated by `||` here, an array in `fabric.mod.json`), each a
/// space-separated list of terms that must all match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate {
    any_of: Vec<Vec<Term>>,
    text: String,
}

impl Predicate {
    pub fn any() -> Self {
        Self { any_of: vec![vec![Term::Any]], text: "*".to_owned() }
    }

    /// From the alternatives in a `fabric.mod.json` array.
    pub fn any_of<S: AsRef<str>>(alternatives: &[S]) -> Result<Self, ParseError> {
        let text = alternatives.iter().map(AsRef::as_ref).collect::<Vec<_>>().join(" || ");
        text.parse()
    }

    pub fn matches(&self, version: &str) -> bool {
        let parsed = SemVer::parse(version);
        self.any_of.iter().any(|all| all.iter().all(|t| t.matches(version, parsed.as_ref())))
    }

    /// Whether some version lower than this one could match.
    pub fn older_could_match(&self, version: &str) -> bool {
        let Some(version) = SemVer::parse(version) else { return true };
        let could = |t: &Term| match t {
            Term::Compare(Op::Lt | Op::Le, _) | Term::Any | Term::Literal(_) => true,
            Term::Compare(_, bound) => *bound < version,
            Term::Prefix(prefix) => {
                let lowest = SemVer { parts: prefix.clone(), pre: Some(String::new()) };
                lowest < version
            }
        };
        self.any_of.iter().any(|all| all.iter().all(could))
    }

    /// Whether this version and every lower one match.
    pub fn older_all_match(&self, version: &str) -> bool {
        let parsed = SemVer::parse(version);
        let upper = |t: &Term| matches!(t, Term::Any | Term::Compare(Op::Lt | Op::Le, _));
        self.any_of
            .iter()
            .any(|all| all.iter().all(|t| upper(t) && t.matches(version, parsed.as_ref())))
    }
}

impl FromStr for Predicate {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let any_of = s
            .split("||")
            .map(|all| {
                let terms: Option<Vec<Term>> = all.split_whitespace().map(Term::parse).collect();
                terms.map(|t| if t.is_empty() { vec![Term::Any] } else { t })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| ParseError::new("version predicate", s))?;
        Ok(Self { any_of, text: s.to_owned() })
    }
}

impl fmt::Display for Predicate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

serde_as_string!(Predicate);

#[cfg(test)]
mod tests {
    use super::*;

    fn check(predicate: &str, yes: &[&str], no: &[&str]) {
        let p: Predicate = predicate.parse().unwrap();
        for v in yes {
            assert!(p.matches(v), "{predicate} should match {v}");
        }
        for v in no {
            assert!(!p.matches(v), "{predicate} should not match {v}");
        }
    }

    #[test]
    fn comparisons() {
        check(">=0.8.0", &["0.8.0", "0.8", "0.10.1", "0.8.0+mc26.1"], &["0.7.9", "0.8.0-beta.1"]);
        check(">=1.21 <1.22", &["1.21", "1.21.11"], &["1.20.6", "1.22"]);
        check("26.1", &["26.1", "26.1.0"], &["26.1.1"]);
        check("*", &["anything", "1.0"], &[]);
        check("", &["1.0"], &[]);
    }

    #[test]
    fn tilde_caret_and_wildcards() {
        check("~1.21", &["1.21", "1.21.11"], &["1.22", "1.20.9", "1.21-alpha.24.10.a"]);
        check("~1.21-", &["1.21-alpha.24.10.a", "1.21-rc.1", "1.21"], &["1.20.6"]);
        check("^0.5.1", &["0.5.1", "0.9"], &["0.5.0", "1.0"]);
        check("26.1.x", &["26.1", "26.1.2", "26.1-alpha.3"], &["26.2", "2.6"]);
        check("26.x", &["26.2"], &["27.1"]);
    }

    #[test]
    fn pre_releases_sort_before_the_release() {
        check("<26.1", &["26.1-alpha.3", "26.1-rc.1"], &["26.1"]);
        check(">=26.1-alpha.10", &["26.1-alpha.11", "26.1-beta.1"], &["26.1-alpha.9"]);
    }

    #[test]
    fn older_versions() {
        let could = |p: &str, v| p.parse::<Predicate>().unwrap().older_could_match(v);
        assert!(could("0.8.x", "0.9.1") && !could("0.10.x", "0.9.1"));
        assert!(could(">=0.8 <0.9", "0.9.1") && !could(">=1.0", "0.9.1"));
        assert!(could("~0.8.2", "0.9.1") && !could("^0.9.1", "0.9.1") && could("*", "0.9.1"));
        assert!(could(">=1.0 || 0.1", "0.9.1"));
        let all = |p: &str, v| p.parse::<Predicate>().unwrap().older_all_match(v);
        assert!(all("<=1.12.0", "1.11.7") && all("*", "1.0") && all("<3.4.0-fabric", "3.3"));
        assert!(!all("<1.8", "1.9") && !all("1.8.x", "1.8.1") && !all(">1.0 <2.0", "1.5"));
    }

    /// From Sodium's and Iris's `fabric.mod.json`.
    #[test]
    fn real_predicates() {
        check("<=1.12.0", &["1.11.7+mc26.3", "1.12.0+mc26.3"], &["1.12.1+mc26.3"]);
        check("0.9.x", &["0.9.3+mc26.3", "0.9.4-beta.2+mc26.3"], &["0.8.12+mc1.21.11"]);
        check("<1.6.0-beta.2", &["1.6.0-beta.1", "1.5.9"], &["1.6.0-beta.2", "1.6.0"]);
        check("<=3.4.0-fabric", &["3.4.0-fabric", "3.3.2"], &["3.4.1"]);
        check("<=26.3-6.8.6", &["26.3-6.8.6", "26.3-6.8.5", "26.2"], &["26.3-6.8.10"]);
        check("26.3.x", &["26.3", "26.3.1"], &["26.2"]);
    }

    #[test]
    fn alternatives_and_literals() {
        let p = Predicate::any_of(&["1.21", "1.21.1"]).unwrap();
        assert!(p.matches("1.21") && p.matches("1.21.1") && !p.matches("1.21.2"));
        assert_eq!(p.to_string().parse(), Ok(p));
        check("custom-build", &["custom-build"], &["1.0"]);
        assert!(">=nonsense".parse::<Predicate>().is_err());
        assert!("1.x.2".parse::<Predicate>().is_err());
    }
}
