// SPDX-License-Identifier: GPL-2.0-or-later
//! `sunset`: Sunset Launcher in a terminal, over `sunset-core`.

mod accounts;
mod args;
mod follow;
mod print;

use std::error::Error;
use std::process::ExitCode;

use clap::Parser;
use sunset_auth::Accounts;
use sunset_core::{AddError, Content, Dirs, LaunchOptions, Launcher, Player, RolledBack};
use sunset_instance::InstanceId;
use sunset_net::{Client, Config};
use sunset_types::{
    BackupSpec, GamePolicy, GameSpec, JavaSpec, Loader, LoaderPolicy, LoaderSpec, Spec, UpdateSpec,
};

use crate::args::{Cli, Command, LoaderArg, LoaderChoice};
use crate::follow::{Answers, events, follow};

pub type Fail = Box<dyn Error>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: Command) -> Result<ExitCode, Fail> {
    let launcher = Launcher::open(Dirs::from_env()?, Client::new(Config::default()))?;
    match command {
        Command::New(new) => make(&launcher, new),
        Command::List => list(&launcher),
        Command::Add(add) => self::add(&launcher, add),
        Command::Update(update) => self::update(&launcher, update),
        Command::Launch(launch) => self::launch(&launcher, launch),
        Command::Loader(set) => loader(&launcher, set),
        Command::Rollback(rollback) => self::rollback(&launcher, rollback),
        Command::Resume { instance } => resume(&launcher, instance),
        Command::Accounts { action } => accounts::run(&launcher, action),
    }
}

fn make(launcher: &Launcher, new: args::New) -> Result<ExitCode, Fail> {
    let account = match &new.account {
        Some(wanted) => {
            let accounts = Accounts::load(&launcher.dirs().accounts())?;
            Some(accounts::find(&accounts, wanted)?.id.clone())
        }
        None => None,
    };
    let (policy, version) = match (new.game, new.snapshots) {
        (Some(game), _) => (GamePolicy::Exact, Some(game.as_str().into())),
        (None, true) => (GamePolicy::LatestSnapshot, None),
        (None, false) => (GamePolicy::LatestRelease, None),
    };
    let loader = new.loader.map(|LoaderArg::Fabric| LoaderSpec {
        kind: Loader::Fabric,
        policy: LoaderPolicy::Latest,
        version: None,
    });
    let spec = Spec {
        name: new.name,
        account,
        game: GameSpec { runtime: "java".into(), policy, version, april_fools: false },
        loader,
        pack: None,
        mods: Vec::new(),
        resource_packs: Vec::new(),
        shader_packs: Vec::new(),
        java: JavaSpec::default(),
        updates: UpdateSpec::default(),
        backups: BackupSpec::default(),
    };
    let instance = launcher.instances().create(&spec)?;
    let id = instance.id();
    println!("Made {id}, in {}.", instance.folder().display());
    println!("`sunset launch {id}` installs and plays it.");
    Ok(ExitCode::SUCCESS)
}

fn list(launcher: &Launcher) -> Result<ExitCode, Fail> {
    let instances = launcher.instances().list()?;
    if instances.is_empty() {
        println!("There are no instances. `sunset new <name>` makes one.");
    }
    for instance in instances {
        let id = instance.id();
        let about = match (instance.spec(), instance.lock()) {
            (Ok(spec), Ok(Some(lock))) => format!("{}  {}", spec.name, print::installed(&lock)),
            (Ok(spec), Ok(None)) => format!("{}  not installed yet", spec.name),
            (Err(error), _) | (_, Err(error)) => format!("can't be read: {error}"),
        };
        println!("{:<20} {about}", id.as_str());
    }
    Ok(ExitCode::SUCCESS)
}

fn add(launcher: &Launcher, add: args::Add) -> Result<ExitCode, Fail> {
    let (on_event, events) = events();
    let job = launcher.add(add.instance.clone(), add.projects, on_event);
    let backups = args::Backups::default();
    let answers = Answers { backups: &backups, update: None, quiet: true };
    let added = match follow(job, events, &answers)? {
        Err(error @ AddError::NoLoader { .. }) => {
            return Err(format!("{error}, with `sunset loader {} fabric`", add.instance).into());
        }
        added => added?,
    };
    for added in &added {
        let what = match added.content {
            Content::Mod => "mod",
            Content::ResourcePack => "resource pack",
            Content::ShaderPack => "shader pack",
        };
        match added.already {
            true => println!("{} ({what}) was already there.", added.title),
            false => println!("Added {} ({what}).", added.title),
        }
    }
    if added.iter().any(|added| !added.already) {
        println!("`sunset update {}` installs them.", add.instance);
    }
    Ok(ExitCode::SUCCESS)
}

fn loader(launcher: &Launcher, set: args::SetLoader) -> Result<ExitCode, Fail> {
    let id = set.instance;
    let loader = match (set.loader, set.version) {
        (LoaderChoice::None, Some(_)) => {
            return Err("vanilla has no version: leave out --version".into());
        }
        (LoaderChoice::None, None) => None,
        (LoaderChoice::Fabric, version) => Some(LoaderSpec {
            kind: Loader::Fabric,
            policy: if version.is_some() { LoaderPolicy::Exact } else { LoaderPolicy::Latest },
            version,
        }),
    };
    let (on_event, events) = events();
    let job = launcher.set_loader(id.clone(), loader, on_event);
    let backups = args::Backups::default();
    let answers = Answers { backups: &backups, update: None, quiet: true };
    let set = follow(job, events, &answers)??;
    println!("{}", print::loader_set(id.as_str(), &set));
    Ok(ExitCode::SUCCESS)
}

fn update(launcher: &Launcher, update: args::Update) -> Result<ExitCode, Fail> {
    let ids: Vec<InstanceId> = match update.instances.is_empty() {
        true => launcher.instances().list()?.iter().map(|i| i.id().clone()).collect(),
        false => update.instances,
    };
    if ids.is_empty() {
        println!("There are no instances to update.");
    }
    let answers = Answers { backups: &update.backups, update: None, quiet: true };
    let mut failed = false;
    // One after another, so that their questions don't mix.
    for id in ids {
        let (on_event, events) = events();
        let job = launcher.update(id.clone(), on_event);
        match follow(job, events, &answers)? {
            Ok(updated) => println!("{}", print::updated(id.as_str(), &updated)),
            Err(error) => {
                eprintln!("error: {id} can't be updated: {error}");
                failed = true;
            }
        }
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn launch(launcher: &Launcher, launch: args::Launch) -> Result<ExitCode, Fail> {
    let player = match &launch.account {
        Some(wanted) => {
            let accounts = Accounts::load(&launcher.dirs().accounts())?;
            Player::Account(accounts::find(&accounts, wanted)?.id.clone())
        }
        None => Player::Chosen,
    };
    #[cfg(debug_assertions)]
    let player = if launch.placeholder { Player::Placeholder } else { player };
    #[cfg(debug_assertions)]
    let signed_in = !launch.placeholder;
    #[cfg(not(debug_assertions))]
    let signed_in = true;
    let update = launch.update.map(Into::into);
    let options = LaunchOptions { update, player };
    let (on_event, events) = events();
    let job = launcher.launch(launch.instance.clone(), options, on_event);
    let answers = Answers { backups: &launch.backups, update, quiet: launch.quiet };
    let played = follow(job, events, &answers)??;
    match &played.update {
        Some(Ok(updated)) => eprintln!("{}", print::updated(launch.instance.as_str(), updated)),
        Some(Err(error)) => eprintln!("The update failed, so it was played as it was: {error}"),
        None => {}
    }
    match (played.online, signed_in) {
        (true, _) => {}
        (false, true) => {
            eprintln!("Mojang couldn't be reached, so this was offline: servers can't be joined.")
        }
        (false, false) => eprintln!("The placeholder played offline: servers can't be joined."),
    }
    Ok(match played.status.success() {
        true => ExitCode::SUCCESS,
        false => {
            eprintln!("Its log: {}", played.log.display());
            ExitCode::FAILURE
        }
    })
}

fn rollback(launcher: &Launcher, rollback: args::Rollback) -> Result<ExitCode, Fail> {
    let id = rollback.instance;
    let (on_event, events) = events();
    let job = launcher.rollback(id.clone(), on_event);
    let answers = Answers { backups: &rollback.backups, update: None, quiet: true };
    let rolled_back = follow(job, events, &answers)??;
    println!("{}", print::rolled_back(id.as_str(), &rolled_back));
    Ok(match rolled_back {
        RolledBack::Done(_) => ExitCode::SUCCESS,
        RolledBack::NotBackedUp(_) | RolledBack::Unanswered => ExitCode::FAILURE,
    })
}

fn resume(launcher: &Launcher, id: InstanceId) -> Result<ExitCode, Fail> {
    let (on_event, events) = events();
    let job = launcher.resume(id.clone(), on_event);
    let backups = args::Backups::default();
    let answers = Answers { backups: &backups, update: None, quiet: true };
    match follow(job, events, &answers)?? {
        true => println!("{id} is updated again, from its next update or launch."),
        false => println!("{id} wasn't held: nothing changed."),
    }
    Ok(ExitCode::SUCCESS)
}
