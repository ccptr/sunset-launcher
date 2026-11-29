// SPDX-License-Identifier: GPL-2.0-or-later
use std::fmt;
use std::str::FromStr;

use sunset_types::{FileName, ParseError};

/// The name of an instance's folder. Unlike the instance's own name, it never
/// changes unless the user renames the folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InstanceId(FileName);

impl InstanceId {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The first ids to try for a new instance, best first.
    pub(crate) fn candidates(name: &str) -> impl Iterator<Item = Self> {
        let slug = slug(name);
        (1..)
            .map(move |n| match n {
                1 => slug.clone(),
                n => format!("{slug}-{n}"),
            })
            // A slug is always a file name.
            .filter_map(|id| id.parse().ok())
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for InstanceId {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, ParseError> {
        let error = || ParseError { what: "instance id", value: s.to_owned() };
        match s.starts_with('.') {
            true => Err(error()),
            false => s.parse().map(Self).map_err(|_| error()),
        }
    }
}

/// A folder name that works everywhere.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    match slug {
        "" => "instance".to_owned(),
        _ if is_reserved(slug) => format!("instance-{slug}"),
        _ => slug.to_owned(),
    }
}

/// Names Windows keeps for devices.
fn is_reserved(slug: &str) -> bool {
    let port = |p| slug.strip_prefix(p).is_some_and(|n| n.len() == 1 && n != "0");
    matches!(slug, "con" | "prn" | "aux" | "nul") || port("com") || port("lpt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        for (name, expected) in [
            ("Vanilla+", "vanilla"),
            ("My  Main (1.21) World!", "my-main-1-21-world"),
            ("  ", "instance"),
            ("新しい世界", "instance"),
            ("../../etc", "etc"),
            ("CON", "instance-con"),
            ("com1", "instance-com1"),
            ("common", "common"),
            ("Été", "t"),
        ] {
            assert_eq!(slug(name), expected, "{name}");
        }
        assert!(slug(&"a b ".repeat(40)).len() <= 40);
        let ids: Vec<_> = InstanceId::candidates("A").take(3).map(|i| i.to_string()).collect();
        assert_eq!(ids, ["a", "a-2", "a-3"]);
    }

    #[test]
    fn ids_are_folders() {
        assert_eq!("My Copy".parse::<InstanceId>().unwrap().as_str(), "My Copy");
        for id in ["", ".", "..", ".hidden", "a/b", "a\\b", "C:"] {
            assert!(id.parse::<InstanceId>().is_err(), "{id}");
        }
    }
}
