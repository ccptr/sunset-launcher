// SPDX-License-Identifier: GPL-2.0-or-later
//! `sunset accounts`.

use std::path::PathBuf;

use sunset_auth::{
    Account, Accounts, PrismAccount, PrismKind, Services, prism_folders, read_prism,
};
use sunset_core::Launcher;

use crate::Fail;
use crate::args::Accounts as Action;

pub fn run(launcher: &Launcher, action: Option<Action>) -> Result<(), Fail> {
    let mut accounts = Accounts::load(&launcher.dirs().accounts())?;
    match action.unwrap_or(Action::List) {
        Action::List => list(&accounts),
        Action::Add { account, prism } => {
            let services = Services::new(launcher.net().clone());
            let (folder, found) = in_prism(account.as_deref(), prism)?;
            let added = accounts.add_prism(&services, &folder, &found.id)?;
            println!("Added {}, signed in to Prism Launcher.", added.name);
            println!(
                "While a game is running, opening Prism Launcher may end its session, as Prism then signs in again."
            );
            Ok(())
        }
        Action::Default { account } => {
            let id = find(&accounts, &account)?.id.clone();
            accounts.set_default(&id)?;
            println!("{} plays when an instance doesn't say who does.", find(&accounts, &id)?.name);
            Ok(())
        }
        Action::Remove { account } => {
            let found = find(&accounts, &account)?.clone();
            accounts.remove(&found.id)?;
            println!("Removed {}.", found.name);
            Ok(())
        }
    }
}

fn list(accounts: &Accounts) -> Result<(), Fail> {
    if accounts.list().is_empty() {
        println!(
            "There are no accounts. `sunset accounts add` adds one signed in to Prism Launcher."
        );
        return Ok(());
    }
    let default = accounts.default().map(|account| account.id.as_str());
    for account in accounts.list() {
        let mark = if Some(account.id.as_str()) == default { "*" } else { " " };
        let from = match &account.prism {
            Some(folder) => format!("Prism Launcher, {}", folder.display()),
            None => "signed in here".to_owned(),
        };
        println!("{mark} {:<16} {}  ({from})", account.name, account.id);
    }
    Ok(())
}

/// By its id, with or without dashes, or by its name, in any case.
pub fn find<'a>(accounts: &'a Accounts, wanted: &str) -> Result<&'a Account, Fail> {
    let found = accounts.list().iter().find(|account| matches(&account.id, &account.name, wanted));
    found
        .ok_or_else(|| format!("there is no account {wanted}: `sunset accounts` shows them").into())
}

fn matches(id: &str, name: &str, wanted: &str) -> bool {
    let wanted_id = wanted.replace('-', "");
    id.eq_ignore_ascii_case(&wanted_id) || name.eq_ignore_ascii_case(wanted)
}

/// The Prism account asked for, or the only one there is, and Prism's folder.
fn in_prism(
    wanted: Option<&str>,
    folder: Option<PathBuf>,
) -> Result<(PathBuf, PrismAccount), Fail> {
    let folders = match folder {
        Some(folder) => vec![folder],
        None => prism_folders(),
    };
    if folders.is_empty() {
        return Err(
            "Prism Launcher's accounts aren't found: --prism says where its data folder is".into(),
        );
    }
    let mut usable = Vec::new();
    for folder in &folders {
        let accounts = read_prism(folder)?;
        let microsoft = accounts.into_iter().filter(|account| account.kind == PrismKind::Microsoft);
        usable.extend(microsoft.map(|account| (folder.clone(), account)));
    }
    let chosen: Vec<_> = match wanted {
        Some(wanted) => {
            usable.into_iter().filter(|(_, a)| matches(&a.id, &a.name, wanted)).collect()
        }
        None => usable,
    };
    match <[_; 1]>::try_from(chosen) {
        Ok([one]) => Ok(one),
        Err(chosen) if chosen.is_empty() => Err(match wanted {
            Some(wanted) => format!("Prism Launcher has no Microsoft account {wanted}"),
            None => "Prism Launcher has no Microsoft accounts".to_owned(),
        }
        .into()),
        Err(chosen) => Err(several(&chosen).into()),
    }
}

fn several(chosen: &[(PathBuf, PrismAccount)]) -> String {
    let mut text = "Prism Launcher has several accounts; say which one:".to_owned();
    for (folder, account) in chosen {
        text.push_str(&format!("\n  {} {} ({})", account.name, account.id, folder.display()));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_found_by_id_or_name() {
        let id = "069a79f444e94726a5befca90e38aaf5";
        assert!(matches(id, "Notch", "notch"));
        assert!(matches(id, "Notch", "069a79f4-44e9-4726-a5be-fca90e38aaf5"));
        assert!(matches(id, "Notch", "069A79F444E94726A5BEFCA90E38AAF5"));
        assert!(!matches(id, "Notch", "Notch2"));
    }
}
