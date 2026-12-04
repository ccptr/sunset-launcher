// SPDX-License-Identifier: GPL-2.0-or-later
//! `sunset accounts`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;

use sunset_auth::{
    Account, Accounts, PrismAccount, PrismKind, Services, prism_folders, read_prism,
};
use sunset_core::Launcher;

use crate::Fail;
use crate::args::Accounts as Action;

pub fn run(launcher: &Launcher, action: Option<Action>) -> Result<ExitCode, Fail> {
    let mut accounts = Accounts::load(&launcher.dirs().accounts())?;
    match action.unwrap_or(Action::List) {
        Action::List => list(&accounts)?,
        Action::Import { account, all, prism } => {
            let wanted = if all { Wanted::All } else { Wanted::One(account.as_deref()) };
            return import(launcher, &mut accounts, wanted, prism);
        }
        Action::Default { account } => {
            let id = find(&accounts, &account)?.id.clone();
            accounts.set_default(&id)?;
            println!("{} plays when an instance doesn't say who does.", find(&accounts, &id)?.name);
        }
        Action::Remove { account } => {
            let found = find(&accounts, &account)?.clone();
            accounts.remove(&found.id)?;
            println!("Removed {}.", found.name);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Which of Prism's accounts to import.
#[derive(Debug, Clone, Copy)]
enum Wanted<'a> {
    /// This one, by its name or id; without one, the only one there is.
    One(Option<&'a str>),
    /// Every Microsoft account.
    All,
}

/// Imports each, going on past those that can't be.
fn import(
    launcher: &Launcher,
    accounts: &mut Accounts,
    wanted: Wanted,
    prism: Option<PathBuf>,
) -> Result<ExitCode, Fail> {
    let services = Services::new(launcher.net().clone());
    let mut imported = false;
    let mut failed = false;
    for (folder, found) in in_prism(wanted, prism)? {
        match accounts.add_prism(&services, &folder, &found.id) {
            Ok(added) => {
                println!("Imported {}, signed in to Prism Launcher.", added.name);
                imported = true;
            }
            Err(error) => {
                eprintln!("error: {} can't be imported: {error}", found.name);
                failed = true;
            }
        }
    }
    if imported {
        println!(
            "While a game is running, opening Prism Launcher may end its session, as Prism then signs in again."
        );
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn list(accounts: &Accounts) -> Result<(), Fail> {
    if accounts.list().is_empty() {
        println!(
            "There are no accounts. `sunset accounts import` imports one signed in to Prism Launcher."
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

/// The Prism accounts asked for, each with Prism's folder.
fn in_prism(wanted: Wanted, folder: Option<PathBuf>) -> Result<Vec<(PathBuf, PrismAccount)>, Fail> {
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
        Wanted::One(Some(wanted)) => {
            usable.into_iter().filter(|(_, a)| matches(&a.id, &a.name, wanted)).collect()
        }
        Wanted::One(None) => usable,
        // The same account, signed in to two Prisms, once.
        Wanted::All => {
            let mut seen = HashSet::new();
            usable.into_iter().filter(|(_, a)| seen.insert(a.id.clone())).collect()
        }
    };
    match (chosen.len(), wanted) {
        (0, Wanted::One(Some(wanted))) => {
            Err(format!("Prism Launcher has no Microsoft account {wanted}").into())
        }
        (0, _) => Err("Prism Launcher has no Microsoft accounts".into()),
        (2.., Wanted::One(_)) => Err(several(&chosen).into()),
        _ => Ok(chosen),
    }
}

fn several(chosen: &[(PathBuf, PrismAccount)]) -> String {
    let mut text =
        "Prism Launcher has several accounts; say which one, or --all for all of them:".to_owned();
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
