// SPDX-License-Identifier: GPL-2.0-or-later
//! What the command line says.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use sunset_core::WhenToUpdate;
use sunset_instance::InstanceId;

/// Minecraft instances that keep up with the latest version.
#[derive(Debug, Parser)]
#[command(name = "sunset", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make a new instance. The first launch installs it.
    New(New),
    /// Show the instances.
    List,
    /// Add mods, resource packs or shader packs from Modrinth to an instance.
    /// The next update installs them.
    Add(Add),
    /// Give an instance a mod loader, change it, or take it away. The next
    /// update installs it.
    Loader(SetLoader),
    /// Check instances for updates, and make them.
    Update(Update),
    /// Play an instance, updating it first or afterwards as `at-launch` says.
    Launch(Launch),
    /// Go back to what an instance had before its last update, and hold it
    /// there. Worlds aren't rolled back, but are backed up first if the game
    /// version changes. Rolling back again goes forward again.
    Rollback(Rollback),
    /// Let a rolled back instance be updated again.
    Resume {
        /// Its id, as `sunset list` shows it.
        instance: InstanceId,
    },
    /// Show the accounts, import them from Prism Launcher, or choose or remove
    /// one.
    Accounts {
        #[command(subcommand)]
        action: Option<Accounts>,
    },
}

#[derive(Debug, Args)]
pub struct New {
    /// What it's called. Its id is made from this.
    pub name: String,
    /// Stay on this Minecraft version, instead of following the latest release.
    #[arg(long, value_name = "VERSION")]
    pub game: Option<String>,
    /// Follow the latest snapshot, instead of the latest release.
    #[arg(long, conflicts_with = "game")]
    pub snapshots: bool,
    /// The loader that runs its mods. Without one, it runs vanilla.
    #[arg(long, value_enum)]
    pub loader: Option<LoaderArg>,
    /// Who plays it (a name or an id), instead of the default account.
    #[arg(long)]
    pub account: Option<String>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LoaderArg {
    Fabric,
}

#[derive(Debug, Args)]
pub struct Add {
    /// Its id, as `sunset list` shows it.
    pub instance: InstanceId,
    /// Each a Modrinth project's slug or id, or its page on modrinth.com.
    #[arg(required = true, value_name = "PROJECT")]
    pub projects: Vec<String>,
}

#[derive(Debug, Args)]
pub struct SetLoader {
    /// Its id, as `sunset list` shows it.
    pub instance: InstanceId,
    /// What runs its mods. With none, it runs vanilla, and its mods are kept
    /// for when it has a loader again.
    #[arg(value_enum)]
    pub loader: LoaderChoice,
    /// Stay on this loader version, instead of following the latest.
    #[arg(long, value_name = "VERSION")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LoaderChoice {
    Fabric,
    #[value(alias = "vanilla")]
    None,
}

#[derive(Debug, Args)]
pub struct Rollback {
    /// Its id, as `sunset list` shows it.
    pub instance: InstanceId,
    #[command(flatten)]
    pub backups: Backups,
}

#[derive(Debug, Args)]
pub struct Update {
    /// Their ids, as `sunset list` shows them. Without any, all of them.
    pub instances: Vec<InstanceId>,
    #[command(flatten)]
    pub backups: Backups,
}

/// Every world is backed up before the game version changes, unless these say
/// otherwise.
#[derive(Debug, Default, Args)]
pub struct Backups {
    /// Don't back up this world (its folder's name) before the game version
    /// changes. Can be given more than once.
    #[arg(long = "skip-backup", value_name = "WORLD")]
    pub skip: Vec<OsString>,
    /// Don't back up any world before the game version changes.
    #[arg(long, conflicts_with = "skip")]
    pub skip_backups: bool,
    /// Change the game version even if some worlds can't be backed up. Without
    /// this, that is asked, or nothing changes.
    #[arg(long)]
    pub even_without_backups: bool,
}

#[derive(Debug, Args)]
pub struct Launch {
    /// Its id, as `sunset list` shows it.
    pub instance: InstanceId,
    /// When to make an update that is found, instead of what `at-launch` says.
    #[arg(long, value_enum, value_name = "WHEN")]
    pub update: Option<When>,
    /// Who plays (a name or an id), instead of the instance's account or the
    /// default one.
    #[arg(long)]
    pub account: Option<String>,
    /// Play without an account, as a placeholder that can't join servers.
    #[cfg(debug_assertions)]
    #[arg(long, conflicts_with = "account")]
    pub placeholder: bool,
    /// Don't show what the game prints. It's in its log either way.
    #[arg(short, long)]
    pub quiet: bool,
    #[command(flatten)]
    pub backups: Backups,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum When {
    /// Make it, then play.
    Before,
    /// Play now; it's downloaded meanwhile, and made once the game has ended.
    After,
    /// Play as it is, and leave the update for another time.
    Skip,
}

impl From<When> for WhenToUpdate {
    fn from(when: When) -> Self {
        match when {
            When::Before => Self::Before,
            When::After => Self::After,
            When::Skip => Self::Skip,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Accounts {
    /// Show them. This is what `sunset accounts` does on its own.
    List,
    /// Import an account that is signed in to Prism Launcher. It keeps signing
    /// in there.
    Import {
        /// Its name or id. Only needed if Prism has more than one.
        #[arg(conflicts_with = "all")]
        account: Option<String>,
        /// Import every Microsoft account Prism has.
        #[arg(short, long)]
        all: bool,
        /// Prism Launcher's data folder, if it isn't found.
        #[arg(long, value_name = "FOLDER")]
        prism: Option<PathBuf>,
    },
    /// Play as this account when an instance doesn't say who plays.
    Default { account: String },
    /// Take an account off the launcher's list. Prism Launcher keeps it.
    Remove { account: String },
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_arguments_make_sense() {
        Cli::command().debug_assert();
    }

    #[test]
    fn instance_ids_are_checked() {
        assert!(Cli::try_parse_from(["sunset", "launch", "../x"]).is_err());
        let cli = Cli::try_parse_from(["sunset", "launch", "my-world", "--update", "after"]);
        let Command::Launch(launch) = cli.unwrap().command else { panic!() };
        assert_eq!(launch.update, Some(When::After));
    }

    #[test]
    fn all_is_a() {
        let cli = Cli::try_parse_from(["sunset", "accounts", "import", "-a"]).unwrap();
        let Command::Accounts { action: Some(Accounts::Import { all, .. }) } = cli.command else {
            panic!()
        };
        assert!(all);
    }

    #[test]
    fn vanilla_is_none() {
        let cli = Cli::try_parse_from(["sunset", "loader", "x", "vanilla"]).unwrap();
        let Command::Loader(set) = cli.command else { panic!() };
        assert_eq!(set.loader, LoaderChoice::None);
    }
}
