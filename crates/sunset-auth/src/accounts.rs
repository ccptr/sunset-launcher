// SPDX-License-Identifier: GPL-2.0-or-later
//! The launcher's own list of accounts, `<data>/accounts.toml`. It has no
//! secrets in it: a Prism account's token stays in Prism's file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sunset_net::Cancel;
use sunset_types::{Session, Token};

use crate::{AuthError, Check, PrismAccount, PrismKind, Services, file, read_prism};

const FORMAT: u32 = 1;
const MAX_FILE: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The Minecraft profile's, without dashes.
    pub id: String,
    pub name: String,
    /// When the launcher last found that it owns the game. Offline play needs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owns_game: Option<Timestamp>,
    /// Prism Launcher's data folder, for an account signed in there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prism: Option<PathBuf>,
}

/// A session to start the game with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Login {
    pub session: Session,
    /// Whether Mojang has just accepted it. If not, Mojang couldn't be reached,
    /// and the game can only be played offline.
    pub online: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    format: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default: Option<String>,
    #[serde(default, rename = "account")]
    accounts: Vec<Account>,
}

impl Stored {
    fn account(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|account| account.id == id)
    }
}

/// Every change is written at once, over what the file has then, so that
/// another launcher's changes aren't lost.
#[derive(Debug)]
pub struct Accounts {
    path: PathBuf,
    stored: Stored,
    /// Tokens Mojang refused, by account.
    refused: HashMap<String, Token>,
}

impl Accounts {
    /// Without a file, there are no accounts yet.
    pub fn load(path: &Path) -> Result<Self, AuthError> {
        let stored = load(path)?;
        Ok(Self { path: path.to_owned(), stored, refused: HashMap::new() })
    }

    pub fn list(&self) -> &[Account] {
        &self.stored.accounts
    }

    pub fn get(&self, id: &str) -> Option<&Account> {
        self.stored.accounts.iter().find(|account| account.id == id)
    }

    /// The one chosen, or else the only one.
    pub fn default(&self) -> Option<&Account> {
        let chosen = self.stored.default.as_deref().and_then(|id| self.get(id));
        let only = || match self.stored.accounts.as_slice() {
            [only] => Some(only),
            _ => None,
        };
        chosen.or_else(only)
    }

    pub fn set_default(&mut self, id: &str) -> Result<(), AuthError> {
        self.existing(id)?;
        self.change(|stored| {
            if stored.accounts.iter().any(|account| account.id == id) {
                stored.default = Some(id.to_owned());
            }
        })
    }

    /// Prism's own file isn't changed.
    pub fn remove(&mut self, id: &str) -> Result<(), AuthError> {
        self.existing(id)?;
        self.change(|stored| {
            stored.accounts.retain(|account| account.id != id);
            if stored.default.as_deref() == Some(id) {
                stored.default = None;
            }
        })
    }

    /// Adds the account signed in to Prism Launcher whose profile is `id`, once
    /// Mojang confirms that it owns the game. One that is already here gets
    /// Prism as where it signs in.
    ///
    /// The front end has to warn that while a game is running, starting Prism
    /// may end that game's session, as Prism then gets a new token.
    pub fn add_prism(
        &mut self,
        services: &Services,
        folder: &Path,
        id: &str,
    ) -> Result<&Account, AuthError> {
        let accounts = read_prism(folder)?;
        let in_prism = accounts.iter().find(|account| account.id == id);
        let Some(in_prism) = in_prism else {
            return Err(AuthError::NoAccount { id: id.to_owned() });
        };
        let token = usable(in_prism)?;
        let check = services.check(&token.token).map_err(|e| match is_refusal(&e) {
            true => AuthError::Expired { name: in_prism.name.clone() },
            false => e.into(),
        });
        let name = owner(in_prism, check?)?;
        let account = Account {
            id: id.to_owned(),
            name,
            owns_game: Some(Timestamp::now()),
            prism: Some(folder.to_owned()),
        };
        self.change(|stored| {
            match stored.account(id) {
                Some(old) => *old = account,
                None => stored.accounts.push(account),
            }
            if stored.default.is_none() {
                stored.default = Some(id.to_owned());
            }
        })?;
        Ok(self.get(id).expect("just added"))
    }

    /// A session for `id`, which Mojang accepts if it can be reached. If it
    /// can't, one for offline play, if the account was found to own the game
    /// before.
    pub fn login(&mut self, services: &Services, id: &str) -> Result<Login, AuthError> {
        let account = self.existing(id)?.clone();
        let in_prism = self.in_prism(&account)?;
        let token = usable(&in_prism)?.token.clone();
        let session = Session {
            name: account.name.clone(),
            uuid: account.id.clone(),
            token: token.clone(),
            xuid: None,
            client_id: None,
        };
        let check = match services.check(&token) {
            Ok(check) => check,
            Err(e) if is_refusal(&e) => {
                self.refused.insert(account.id.clone(), token);
                return Err(AuthError::Expired { name: account.name });
            }
            Err(e) if e.is_offline() || e.is_transient() => {
                return match account.owns_game {
                    Some(_) => Ok(Login { session, online: false }),
                    None => Err(AuthError::NeverChecked { name: account.name, source: e }),
                };
            }
            Err(e) => return Err(e.into()),
        };
        let name = match owner(&in_prism, check) {
            Ok(name) => name,
            Err(e @ AuthError::NotOwned { .. }) => {
                self.change(|stored| {
                    if let Some(account) = stored.account(id) {
                        account.owns_game = None;
                    }
                })?;
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        self.change(|stored| {
            if let Some(account) = stored.account(id) {
                account.name.clone_from(&name);
                account.owns_game = Some(Timestamp::now());
            }
        })?;
        Ok(Login { session: Session { name, ..session }, online: true })
    }

    /// Waits for Prism to renew the token of `id`: until its file has one that
    /// hasn't expired and that Mojang hasn't refused. Prism's file is read
    /// again every `every`.
    pub fn wait_for_prism(
        &self,
        id: &str,
        cancel: &Cancel,
        every: Duration,
    ) -> Result<(), AuthError> {
        let account = self.existing(id)?;
        loop {
            match self.in_prism(account) {
                Ok(in_prism) => {
                    let fresh = in_prism.token.as_ref().is_some_and(|token| {
                        !token.has_expired(Timestamp::now())
                            && self.refused.get(id) != Some(&token.token)
                    });
                    if fresh {
                        return Ok(());
                    }
                }
                // Prism replaces its file whole, so this is for good.
                Err(e @ (AuthError::SignedOut { .. } | AuthError::PrismFormat { .. })) => {
                    return Err(e);
                }
                // A file that is being moved, say.
                Err(_) => {}
            }
            sleep(cancel, every)?;
        }
    }

    fn existing(&self, id: &str) -> Result<&Account, AuthError> {
        self.get(id).ok_or_else(|| AuthError::NoAccount { id: id.to_owned() })
    }

    /// The account as Prism has it now.
    fn in_prism(&self, account: &Account) -> Result<PrismAccount, AuthError> {
        let name = account.name.clone();
        // Only Prism's accounts exist so far.
        let Some(folder) = &account.prism else { return Err(AuthError::SignedOut { name }) };
        let accounts = read_prism(folder)?;
        let found = accounts.into_iter().find(|in_prism| in_prism.id == account.id);
        found.ok_or(AuthError::SignedOut { name })
    }

    /// Changes what the file has now, and writes it.
    fn change(&mut self, change: impl FnOnce(&mut Stored)) -> Result<(), AuthError> {
        let mut stored = load(&self.path)?;
        change(&mut stored);
        stored.format = FORMAT;
        let text = toml::to_string(&stored).expect("accounts are always valid TOML");
        file::write(&self.path, &text)?;
        self.stored = stored;
        Ok(())
    }
}

fn load(path: &Path) -> Result<Stored, AuthError> {
    let Some(bytes) = file::read(path, MAX_FILE)? else {
        return Ok(Stored { format: FORMAT, ..Stored::default() });
    };
    let text = String::from_utf8_lossy(&bytes);
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    // First, since nothing is known about what else a newer one has in it.
    if let Ok(Format { format }) = toml::from_str(&text)
        && format > FORMAT
    {
        return Err(AuthError::Newer { path: path.to_owned(), format });
    }
    let error = |e| AuthError::Toml { path: path.to_owned(), source: Box::new(e) };
    toml::from_str(&text).map_err(error)
}

/// The token of a Microsoft account, if it hasn't expired.
fn usable(in_prism: &PrismAccount) -> Result<&crate::PrismToken, AuthError> {
    let name = || in_prism.name.clone();
    if in_prism.kind == PrismKind::Offline {
        return Err(AuthError::PrismOffline { name: name() });
    }
    // An expired one is still tried, as without a network the game can be played
    // offline with it.
    in_prism.token.as_ref().ok_or_else(|| AuthError::Expired { name: name() })
}

/// The profile's current name, if Mojang says that the token is for it and that
/// it owns the game.
fn owner(in_prism: &PrismAccount, check: Option<Check>) -> Result<String, AuthError> {
    let Some(check) = check else { return Err(AuthError::NoProfile) };
    if check.id != in_prism.id {
        return Err(AuthError::WrongProfile { name: in_prism.name.clone(), other: check.name });
    }
    match check.owns_game {
        true => Ok(check.name),
        false => Err(AuthError::NotOwned { name: check.name }),
    }
}

/// Mojang refused the token: it has expired, or Prism's sign-in was undone.
fn is_refusal(e: &sunset_net::Error) -> bool {
    matches!(e, sunset_net::Error::Status { code: 401 | 403, .. })
}

fn sleep(cancel: &Cancel, time: Duration) -> Result<(), AuthError> {
    let end = std::time::Instant::now() + time;
    loop {
        if cancel.is_cancelled() {
            return Err(AuthError::Cancelled);
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}
