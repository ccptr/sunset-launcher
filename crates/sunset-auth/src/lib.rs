// SPDX-License-Identifier: GPL-2.0-or-later
//! Accounts: the launcher's list of them, and getting a [`Session`] for one.
//! For now they all come from Prism Launcher (ARCHITECTURE.md, Authentication).

mod accounts;
mod file;
mod prism;
mod services;

use std::io;
use std::path::PathBuf;

pub use accounts::{Account, Accounts, Login};
pub use prism::{PRISM_FORMAT, PrismAccount, PrismKind, PrismToken, prism_folders, read_prism};
pub use services::{Check, SERVICES, Services};
pub use sunset_types::{Session, Token};

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{} can't be read: {source}", path.display())]
    Toml { path: PathBuf, source: Box<toml::de::Error> },
    #[error("{} is from a newer launcher (format {format})", path.display())]
    Newer { path: PathBuf, format: u32 },
    #[error("{} isn't Prism Launcher's list of accounts: {source}", path.display())]
    PrismJson { path: PathBuf, source: serde_json::Error },
    #[error(
        "{} is in Prism Launcher's account format {found}, and only format {PRISM_FORMAT} can be read",
        path.display()
    )]
    PrismFormat { path: PathBuf, found: String },
    #[error("there is no account {id}")]
    NoAccount { id: String },
    #[error("{name} isn't signed in to Prism Launcher any more")]
    SignedOut { name: String },
    #[error("{name} is an offline account in Prism Launcher, which can't be used")]
    PrismOffline { name: String },
    #[error("{name}'s sign-in has expired: open Prism Launcher to renew it")]
    Expired { name: String },
    #[error("there is no Minecraft: Java Edition profile for this account")]
    NoProfile,
    #[error("{name} doesn't own Minecraft: Java Edition")]
    NotOwned { name: String },
    #[error("Prism Launcher's sign-in for {name} is for {other} instead")]
    WrongProfile { name: String, other: String },
    #[error("{name} can't be checked with Mojang, so it can't be played offline yet: {source}")]
    NeverChecked { name: String, source: sunset_net::Error },
    #[error(transparent)]
    Net(#[from] sunset_net::Error),
    #[error("Prism Launcher's folder {} can't be watched for a new sign-in: {source}", folder.display())]
    Unwatched { folder: PathBuf, source: notify::Error },
    #[error("cancelled")]
    Cancelled,
}
