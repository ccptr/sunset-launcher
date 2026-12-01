// SPDX-License-Identifier: GPL-2.0-or-later

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

/// Only the two that Mojang still makes versions for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arch {
    X86_64,
    Arm64,
}

/// What the game would run on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
    /// The system's own version, such as `10.0.22631`. Without it, anything
    /// that depends on it doesn't apply, which so far only Windows has.
    pub version: Option<String>,
}

impl Platform {
    /// This computer. `None` if Minecraft doesn't run on it.
    pub fn current() -> Option<Self> {
        let os = match std::env::consts::OS {
            "linux" => Os::Linux,
            "macos" => Os::MacOs,
            "windows" => Os::Windows,
            _ => return None,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Arm64,
            _ => return None,
        };
        Some(Self { os, arch, version: system_version() })
    }
}

#[cfg(windows)]
fn system_version() -> Option<String> {
    // What Windows really is, not what it tells programs made for older ones.
    let version = windows_version::OsVersion::current();
    Some(format!("{}.{}.{}", version.major, version.minor, version.build))
}

#[cfg(not(windows))]
fn system_version() -> Option<String> {
    None
}

impl Os {
    /// What version JSONs call it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Linux => "linux",
            Self::MacOs => "osx",
            Self::Windows => "windows",
        }
    }
}

impl Arch {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Arm64 => "arm64",
        }
    }
}
