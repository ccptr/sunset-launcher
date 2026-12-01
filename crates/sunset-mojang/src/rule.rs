// SPDX-License-Identifier: GPL-2.0-or-later
//! Rules say when a library or an argument is used. One with anything in it that
//! isn't known doesn't apply.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::{Arch, Platform};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Allow,
    Disallow,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rule {
    pub action: Action,
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: BTreeMap<String, bool>,
    #[serde(flatten)]
    unknown: BTreeMap<String, IgnoredAny>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsRule {
    pub name: Option<String>,
    pub arch: Option<String>,
    /// A regular expression.
    pub version: Option<String>,
    pub version_range: Option<VersionRange>,
    #[serde(flatten)]
    unknown: BTreeMap<String, IgnoredAny>,
}

/// From `min` up to, but without, `max`: Mojang uses the same version as the one
/// and the other for two alternatives.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VersionRange {
    pub min: Option<String>,
    pub max: Option<String>,
    #[serde(flatten)]
    unknown: BTreeMap<String, IgnoredAny>,
}

/// Whether what has these rules is used. The last one that applies decides.
/// `features` are those the launcher turned on (`has_custom_resolution`).
pub fn allowed(rules: &[Rule], platform: &Platform, features: &[&str]) -> bool {
    let last = rules.iter().rfind(|rule| rule.applies(platform, features));
    last.map_or(rules.is_empty(), |rule| rule.action == Action::Allow)
}

impl Rule {
    fn applies(&self, platform: &Platform, features: &[&str]) -> bool {
        self.unknown.is_empty()
            && self.action != Action::Unknown
            && self.os.as_ref().is_none_or(|os| os.applies(platform))
            && self.features.iter().all(|(name, &on)| features.contains(&name.as_str()) == on)
    }
}

impl OsRule {
    fn applies(&self, platform: &Platform) -> bool {
        let arch = |name: &str| match platform.arch {
            Arch::X86_64 => matches!(name, "x86_64" | "amd64"),
            Arch::Arm64 => matches!(name, "arm64" | "aarch64"),
        };
        let version = platform.version.as_deref();
        self.unknown.is_empty()
            && self.name.as_deref().is_none_or(|name| name == platform.os.name())
            && self.arch.as_deref().is_none_or(arch)
            && self.version.as_deref().is_none_or(|p| version.is_some_and(|v| matches(p, v)))
            && self.version_range.as_ref().is_none_or(|r| version.is_some_and(|v| r.contains(v)))
    }
}

/// The only pattern Mojang has used is `^10\.`, so it's read as a fixed start.
/// Versions are digits and dots, so a pattern with more in it doesn't match.
fn matches(pattern: &str, version: &str) -> bool {
    let start = pattern.strip_prefix('^').map(|start| start.replace("\\.", "."));
    start.is_some_and(|start| version.starts_with(&start))
}

impl VersionRange {
    fn contains(&self, version: &str) -> bool {
        let Some(version) = numbers(version) else { return false };
        // A bound that can't be read is one that isn't met.
        let is = |bound: &Option<String>, met: fn(&[u32], &[u32]) -> bool| {
            let Some(bound) = bound else { return true };
            numbers(bound).is_some_and(|bound| met(&version, &bound))
        };
        self.unknown.is_empty()
            && is(&self.min, |v, min| v >= min)
            && is(&self.max, |v, max| v < max)
    }
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::Os;

    const LINUX: Platform = Platform { os: Os::Linux, arch: Arch::X86_64, version: None };

    fn windows(version: &str) -> Platform {
        Platform { os: Os::Windows, arch: Arch::X86_64, version: Some(version.to_owned()) }
    }

    fn check(rules: Value, platform: &Platform, features: &[&str]) -> bool {
        allowed(&serde_json::from_value::<Vec<Rule>>(rules).unwrap(), platform, features)
    }

    #[test]
    fn the_last_one_that_applies_decides() {
        let mac = Platform { os: Os::MacOs, ..LINUX };
        assert!(check(json!([]), &LINUX, &[]));
        let only_mac = json!([{ "action": "allow", "os": { "name": "osx" } }]);
        assert!(check(only_mac.clone(), &mac, &[]));
        assert!(!check(only_mac, &LINUX, &[]));
        let not_mac =
            json!([{ "action": "allow" }, { "action": "disallow", "os": { "name": "osx" } }]);
        assert!(!check(not_mac.clone(), &mac, &[]));
        assert!(check(not_mac, &LINUX, &[]));
        let swapped =
            json!([{ "action": "disallow", "os": { "name": "osx" } }, { "action": "allow" }]);
        assert!(check(swapped, &mac, &[]));
    }

    #[test]
    fn features() {
        let demo = json!([{ "action": "allow", "features": { "is_demo_user": true } }]);
        assert!(!check(demo.clone(), &LINUX, &[]));
        assert!(!check(demo.clone(), &LINUX, &["has_custom_resolution"]));
        assert!(check(demo, &LINUX, &["is_demo_user"]));
        let not_demo = json!([{ "action": "allow", "features": { "is_demo_user": false } }]);
        assert!(check(not_demo.clone(), &LINUX, &[]));
        assert!(!check(not_demo, &LINUX, &["is_demo_user"]));
    }

    #[test]
    fn architectures() {
        let rule = |arch: &str| json!([{ "action": "allow", "os": { "arch": arch } }]);
        let arm = Platform { arch: Arch::Arm64, ..LINUX };
        assert!(!check(rule("x86"), &LINUX, &[]));
        assert!(!check(rule("x86"), &arm, &[]));
        assert!(check(rule("x86_64"), &LINUX, &[]));
        assert!(!check(rule("x86_64"), &arm, &[]));
        assert!(check(rule("arm64"), &arm, &[]));
    }

    #[test]
    fn system_versions() {
        let ten = json!([{ "action": "allow", "os": { "name": "windows", "version": "^10\\." } }]);
        assert!(check(ten.clone(), &windows("10.0.22631"), &[]));
        assert!(!check(ten.clone(), &windows("100.0"), &[]));
        assert!(!check(ten.clone(), &windows("6.1"), &[]));
        let unknown = Platform { version: None, ..windows("") };
        assert!(!check(ten, &unknown, &[]));
        let other = json!([{ "action": "allow", "os": { "version": "^1[01]\\." } }]);
        assert!(!check(other, &windows("10.0"), &[]), "not understood");
    }

    #[test]
    fn version_ranges_leave_no_gap_and_no_overlap() {
        let rule = |bound: &str| {
            let range = json!({ bound: "10.0.17134" });
            json!([{ "action": "allow", "os": { "name": "windows", "versionRange": range } }])
        };
        for (version, newer) in [
            ("10.0.22631", true),
            ("10.0.17134", true),
            ("10.0.17134.1", true),
            ("11", true),
            ("10.0.17133", false),
            ("10.0.9999", false),
            ("6.1.7601", false),
        ] {
            assert_eq!(check(rule("min"), &windows(version), &[]), newer, "{version}");
            assert_eq!(check(rule("max"), &windows(version), &[]), !newer, "{version}");
        }
        for version in ["", "ten"] {
            assert!(!check(rule("min"), &windows(version), &[]));
            assert!(!check(rule("max"), &windows(version), &[]));
        }
    }

    #[test]
    fn what_is_not_known_does_not_apply() {
        for rule in [
            json!({ "action": "maybe" }),
            json!({ "action": "allow", "moon": "full" }),
            json!({ "action": "allow", "os": { "name": "linux", "distribution": "x" } }),
            json!({ "action": "allow", "os": { "versionRange": { "step": 2 } } }),
        ] {
            assert!(!check(json!([rule]), &LINUX, &[]), "{rule}");
            assert!(check(json!([{ "action": "allow" }, rule]), &LINUX, &[]), "{rule}");
        }
    }
}
