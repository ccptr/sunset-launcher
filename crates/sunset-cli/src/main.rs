// SPDX-License-Identifier: GPL-2.0-or-later
//! `sunset`: Sunset Launcher in a terminal, over `sunset-core`.

mod accounts;
mod args;
mod choose;
mod follow;
mod interrupt;
mod print;
mod show;
mod target;

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use sunset_auth::Accounts;
use sunset_core::{
    AddError, Chosen, Content, Dirs, ExportError, ExportKind, ExportOptions, GameChoice, Kind,
    LaunchError, LaunchOptions, Launcher, PackError, Player, RemoveError, RepairError,
    RepairOptions, RolledBack, SearchOptions,
};
use sunset_instance::{Instance, InstanceId};
use sunset_net::{Client, Config};
use sunset_types::{
    BackupSpec, Droppable, GamePolicy, GameSpec, JavaSpec, Loader, LoaderPolicy, LoaderSpec, Side,
    Source, Spec, UpdateSpec,
};

use crate::args::{Cli, Command, KindArg, LoaderArg, LoaderChoice, MarkArg, PackAction};
use crate::follow::{Answers, events, follow};
use crate::target::{Target, typed};

pub type Fail = Box<dyn Error>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(error) = interrupt::catch() {
        eprintln!("Ctrl-C can't be caught, so it leaves at once: {error}");
    }
    let code = match run(cli.command, cli.downloads) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    };
    match interrupt::pressed() {
        true => ExitCode::from(interrupt::EXIT),
        false => code,
    }
}

fn run(command: Command, downloads: Option<PathBuf>) -> Result<ExitCode, Fail> {
    let mut dirs = Dirs::from_env()?;
    if let Some(downloads) = downloads {
        dirs.downloads = Some(std::path::absolute(downloads)?);
    }
    let launcher = Launcher::open(dirs, Client::new(Config::default()))?;
    match command {
        Command::New(new) => make(&launcher, new),
        Command::List => list(&launcher),
        Command::Show { instance } => show(&launcher, &instance),
        Command::Search(search) => self::search(&launcher, search),
        Command::Add(add) => self::add(&launcher, add),
        Command::Remove(remove) => self::remove(&launcher, remove),
        Command::Disable(toggle) => self::toggle(&launcher, toggle, false),
        Command::Enable(toggle) => self::toggle(&launcher, toggle, true),
        Command::Mark(mark) => self::mark(&launcher, mark),
        Command::Delete(delete) => self::delete(&launcher, &delete),
        Command::Update(update) => self::update(&launcher, update),
        Command::Launch(launch) => self::launch(&launcher, launch),
        Command::Export(export) => self::export(&launcher, export),
        Command::Loader(set) => loader(&launcher, set),
        Command::Game(set) => game(&launcher, set),
        Command::Pack(pack) => self::pack(&launcher, pack),
        Command::Rollback(rollback) => self::rollback(&launcher, rollback),
        Command::Repair(repair) => self::repair(&launcher, repair),
        Command::Resume { instance } => resume(&launcher, &instance),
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
        game: GameSpec {
            runtime: "java".into(),
            side: if new.server { Side::Server } else { Side::Client },
            policy,
            version,
            april_fools: false,
            standalone: false,
        },
        loader,
        pack: None,
        mods: Vec::new(),
        resource_packs: Vec::new(),
        shader_packs: Vec::new(),
        java: JavaSpec::default(),
        updates: UpdateSpec::default(),
        backups: BackupSpec::default(),
    };
    let (on_event, events) = events();
    let job = launcher.create(spec, new.pack, new.folder, on_event);
    let answers = Answers { accept_eula: new.accept_eula, ..Answers::default() };
    let made = follow(job, events, &answers)??;
    let id = typed(&made.id);
    match made.id.folder() {
        Some(folder) => println!("Made a server in {}.", folder.display()),
        None => println!("Made {id}, in {}.", made.folder.display()),
    }
    if let Some(pack) = &made.pack {
        println!("{}", print::pack_added(pack));
    }
    if new.snapshots {
        println!("{}", print::SNAPSHOTS);
    }
    match new.server {
        true => println!(
            "`sunset launch {id}` installs and runs it, and `sunset export {id} <folder>` \
             puts it in a folder of its own."
        ),
        false => println!("`sunset launch {id}` installs and plays it."),
    }
    Ok(ExitCode::SUCCESS)
}

/// Those in the data folder, and the portable one the current directory is in,
/// if it's in one.
fn all(launcher: &Launcher) -> Result<Vec<Instance>, Fail> {
    let mut instances = launcher.instances().list()?;
    // One that can't be told, as the current directory is gone, isn't there.
    let here = std::env::current_dir().ok();
    if let Some(instance) = here.and_then(|here| launcher.instances().portable_around(&here).ok()) {
        instances.extend(instance);
    }
    Ok(instances)
}

fn list(launcher: &Launcher) -> Result<ExitCode, Fail> {
    let instances = all(launcher)?;
    if instances.is_empty() {
        println!("There are no instances. `sunset new <name>` makes one.");
    }
    for instance in instances {
        let id = typed(instance.id());
        let name = |spec: &Spec| match spec.game.side {
            Side::Client => spec.name.clone(),
            Side::Server => format!("{} (server)", spec.name),
        };
        let about = match (instance.spec(), instance.lock()) {
            (Ok(spec), Ok(Some(lock))) => format!("{}  {}", name(&spec), print::installed(&lock)),
            (Ok(spec), Ok(None)) => format!("{}  not installed yet", name(&spec)),
            (Err(error), _) | (_, Err(error)) => format!("can't be read: {error}"),
        };
        println!("{id:<20} {about}");
    }
    Ok(ExitCode::SUCCESS)
}

fn show(launcher: &Launcher, target: &Target) -> Result<ExitCode, Fail> {
    let instance = launcher.instances().get(&target.id()?)?;
    let id = typed(instance.id());
    let (spec, lock) = (instance.spec()?, instance.lock()?);
    println!("{}", show::shown(&id, instance.folder(), &spec, lock.as_ref()));
    Ok(ExitCode::SUCCESS)
}

fn search(launcher: &Launcher, search: args::Search) -> Result<ExitCode, Fail> {
    let fits = search.fits.as_ref().map(Target::id).transpose()?;
    let shown = fits.as_ref().map(typed);
    let on = match (search.modrinth, search.curseforge) {
        (true, _) => vec![Source::Modrinth],
        (_, true) => vec![Source::CurseForge],
        _ => vec![Source::Modrinth, Source::CurseForge],
    };
    let kind = match search.kind {
        None => Kind::Other,
        Some(KindArg::Mod) => Kind::Mod,
        Some(KindArg::Modpack) => Kind::Modpack,
        Some(KindArg::ResourcePack) => Kind::ResourcePack,
        Some(KindArg::ShaderPack) => Kind::ShaderPack,
    };
    let options =
        SearchOptions { query: search.words.join(" "), kind, on, fits, limit: search.limit };
    let (on_event, events) = events();
    let job = launcher.search(options, on_event);
    let searched = follow(job, events, &Answers::default())??;
    println!("{}", print::searched(&searched, shown.as_deref()));
    let failed = searched.found.iter().all(|(_, found)| found.is_err());
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn add(launcher: &Launcher, add: args::Add) -> Result<ExitCode, Fail> {
    let instance = add.instance.id()?;
    let id = typed(&instance);
    let (on_event, events) = events();
    let job = launcher.add(instance, add.projects, on_event);
    let answers = Answers { track: add.track, ..Answers::default() };
    let added = match follow(job, events, &answers)? {
        Err(error @ AddError::NoLoader { .. }) => {
            return Err(format!("{error}, with `sunset loader {id} fabric`").into());
        }
        Err(error @ AddError::OtherPack { .. }) => {
            return Err(format!("{error}: `sunset pack {id} remove` takes it away").into());
        }
        added => added?,
    };
    for added in &added {
        let what = match added.content {
            Content::Mod => "mod",
            Content::ResourcePack => "resource pack",
            Content::ShaderPack => "shader pack",
            Content::Pack => "modpack",
        };
        match (added.already, added.content) {
            (true, _) => println!("{} ({what}) was already there.", added.title),
            (false, Content::Pack) => println!("{}", print::pack_added(added)),
            (false, _) => {
                let mut text = format!("Added {} ({what})", added.title);
                if let Some(file) = &added.from_file {
                    let on = print::platform(added.key.source());
                    text += &format!(", following it on {on} rather than keeping {file} as it is");
                }
                if let Some(old) = &added.replaces {
                    text += &format!(", in place of {old}");
                }
                println!("{text}.");
            }
        }
    }
    if added.iter().any(|added| !added.already) {
        println!("`sunset update {id}` installs them.");
    }
    Ok(ExitCode::SUCCESS)
}

fn remove(launcher: &Launcher, remove: args::Remove) -> Result<ExitCode, Fail> {
    let instance = remove.instance.id()?;
    let id = typed(&instance);
    let installed = launcher.instances().get(&instance)?.lock()?.is_some();
    let (on_event, events) = events();
    let job = launcher.remove(instance, remove.projects, on_event);
    let answers = Answers::default();
    let taken = match follow(job, events, &answers)? {
        Err(error @ RemoveError::InPack(_)) => {
            return Err(format!("{error}; `sunset disable` can turn it off").into());
        }
        taken => taken?,
    };
    for taken in &taken {
        let what = match taken.content {
            Content::Mod => "mod",
            Content::ResourcePack => "resource pack",
            Content::ShaderPack => "shader pack",
            Content::Pack => "modpack",
        };
        match &taken.pack {
            Some(removed) => println!("{}", print::pack_taken(&taken.name, removed)),
            None => println!("Removed {} ({what}).", taken.name),
        }
    }
    if installed && !taken.is_empty() {
        println!("`sunset update {id}` takes their files out.");
    }
    Ok(ExitCode::SUCCESS)
}

fn toggle(launcher: &Launcher, toggle: args::Toggle, on: bool) -> Result<ExitCode, Fail> {
    let instance = toggle.instance.id()?;
    let id = typed(&instance);
    let installed = launcher.instances().get(&instance)?.lock()?.is_some();
    let (on_event, events) = events();
    let job = launcher.set_enabled(instance, toggle.projects, on, on_event);
    let toggled = follow(job, events, &Answers::default())??;
    let state = if on { "on" } else { "off" };
    for toggled in &toggled {
        let what = match (toggled.in_pack, toggled.content) {
            (true, _) => "the modpack's mod",
            (false, Content::Mod) => "mod",
            (false, Content::ResourcePack) => "resource pack",
            (false, Content::ShaderPack) => "shader pack",
            (false, Content::Pack) => "modpack",
        };
        match toggled.already {
            true => println!("{} ({what}) was already {state}.", toggled.name),
            false => println!("Turned {state} {} ({what}).", toggled.name),
        }
    }
    if installed && toggled.iter().any(|t| !t.already) {
        match on {
            true => println!("`sunset update {id}` puts their files back."),
            false => println!("`sunset update {id}` takes their files out."),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn mark(launcher: &Launcher, mark: args::Mark) -> Result<ExitCode, Fail> {
    let instance = mark.instance.id()?;
    let id = typed(&instance);
    let installed = launcher.instances().get(&instance)?.lock()?.is_some();
    let droppable = match mark.how {
        MarkArg::Droppable => Droppable::Yes,
        MarkArg::Required => Droppable::No,
        MarkArg::Auto => Droppable::Auto,
    };
    let (on_event, events) = events();
    let job = launcher.mark(instance, mark.projects, droppable, on_event);
    let marked = follow(job, events, &Answers::default())??;
    for marked in &marked {
        let what = match marked.content {
            Content::Pack => "modpack",
            _ => "mod",
        };
        let name = &marked.name;
        let line = match (marked.now, marked.was == marked.now) {
            (Droppable::Auto, true) => format!("{name} ({what}) was already guessed about."),
            (Droppable::Auto, false) => format!("{name} ({what}) is guessed about again."),
            (now, true) => format!("{name} ({what}) was already {}.", print::droppable(now)),
            (now, false) => format!("{name} ({what}) is {} now.", print::droppable(now)),
        };
        println!("{line}");
    }
    if installed && marked.iter().any(|m| m.was != m.now) {
        println!("`sunset update {id}` goes by it.");
    }
    Ok(ExitCode::SUCCESS)
}

fn delete(launcher: &Launcher, delete: &args::Delete) -> Result<ExitCode, Fail> {
    let instance = launcher.instances().get(&delete.instance.id()?)?;
    let id = typed(instance.id());
    if !delete.yes {
        eprintln!("{}", print::to_delete(&id, &instance));
        match follow::ask_yes(&format!("Delete {id}? [y/N] ")) {
            Some(true) => {}
            Some(false) => {
                println!("Nothing was deleted.");
                return Ok(ExitCode::FAILURE);
            }
            None => {
                return Err("there is no terminal to ask in, so nothing was deleted: --yes \
                            deletes it without asking"
                    .into());
            }
        }
    }
    let (on_event, events) = events();
    let job = launcher.delete(instance.id().clone(), on_event);
    let left = follow(job, events, &Answers::default())??;
    match instance.is_portable() {
        true => println!("{id} has no launcher files any more: it's a server folder of its own."),
        false => println!("Deleted {id}."),
    }
    if !left.is_empty() {
        let paths: Vec<String> = left.iter().map(|p| p.display().to_string()).collect();
        println!("These couldn't be removed, and are left over: {}.", paths.join(", "));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn loader(launcher: &Launcher, set: args::SetLoader) -> Result<ExitCode, Fail> {
    let instance = set.instance.id()?;
    let id = typed(&instance);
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
    let job = launcher.set_loader(instance, loader, on_event);
    let answers = Answers::default();
    let set = follow(job, events, &answers)??;
    println!("{}", print::loader_set(&id, &set));
    Ok(ExitCode::SUCCESS)
}

fn game(launcher: &Launcher, set: args::SetGame) -> Result<ExitCode, Fail> {
    let instance = set.instance.id()?;
    let id = typed(&instance);
    let choice = match set.game.trim() {
        "latest" | "release" => GameChoice::LatestRelease,
        "snapshot" | "snapshots" => GameChoice::LatestSnapshot,
        "pack" | "modpack" => GameChoice::FollowPack,
        version => GameChoice::Exact(version.into()),
    };
    let (on_event, events) = events();
    let job = launcher.set_game(instance, choice, on_event);
    let set = follow(job, events, &Answers::default())??;
    println!("{}", print::game_set(&id, &set));
    Ok(ExitCode::SUCCESS)
}

fn pack(launcher: &Launcher, pack: args::Pack) -> Result<ExitCode, Fail> {
    let instance = pack.instance.id()?;
    let id = typed(&instance);
    match pack.action.unwrap_or(PackAction::Show) {
        PackAction::Show => {
            let instance = launcher.instances().get(&instance)?;
            println!("{}", print::pack(&id, &instance.spec()?, instance.lock()?.as_ref()));
        }
        PackAction::Optional { which } => {
            // An update installs them all then; here that would undo choices.
            if which.is_none() && !choose::can_ask() {
                let error = "there is no terminal to choose in: `all` or `none` says which";
                return Err(format!("{error}, as in `sunset pack {id} optional none`").into());
            }
            let (on_event, events) = events();
            let job = launcher.choose_optional(instance, on_event);
            let answers = Answers { optional: which, ..Answers::default() };
            match follow(job, events, &answers)? {
                Ok(Chosen::Done { changed: true, .. }) => {
                    println!("`sunset update {id}` installs what is ticked, and removes the rest.");
                }
                Ok(Chosen::Done { changed: false, .. }) => println!("Nothing changed."),
                Ok(Chosen::NoneOptional) => {
                    println!("The installed version of the pack has no optional files.");
                }
                Ok(Chosen::Unanswered) => {
                    println!("Nothing changed, as the question went unanswered.");
                    return Ok(ExitCode::FAILURE);
                }
                Err(PackError::NoPack) => {
                    return Err(
                        format!("{id} has no modpack: `sunset add {id} <pack>` adds one").into()
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
        PackAction::Remove => {
            let (on_event, events) = events();
            let job = launcher.remove_pack(instance, on_event);
            match follow(job, events, &Answers::default())?? {
                Some(removed) => println!("{}", print::pack_removed(&id, &removed)),
                None => println!("{id} has no modpack: nothing changed."),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn update(launcher: &Launcher, update: args::Update) -> Result<ExitCode, Fail> {
    let ids: Vec<InstanceId> = match update.instances.is_empty() {
        true => all(launcher)?.iter().map(|i| i.id().clone()).collect(),
        false => update.instances.iter().map(Target::id).collect::<Result<_, _>>()?,
    };
    if ids.is_empty() {
        println!("There are no instances to update.");
    }
    let answers = Answers {
        backups: &update.backups,
        optional: update.optional,
        track: update.track,
        ..Answers::default()
    };
    let mut failed = false;
    // One after another, so that their questions don't mix.
    for instance in ids {
        if interrupt::pressed() {
            break;
        }
        let id = typed(&instance);
        let (on_event, events) = events();
        let job = launcher.update(instance, on_event);
        match follow(job, events, &answers)? {
            Ok(updated) => println!("{}", print::updated(&id, &updated)),
            Err(error) => {
                eprintln!("error: {id} can't be updated: {error}");
                failed = true;
            }
        }
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn repair(launcher: &Launcher, repair: args::Repair) -> Result<ExitCode, Fail> {
    let every = repair.instances.is_empty();
    let ids: Vec<InstanceId> = match every {
        true => all(launcher)?.iter().map(|i| i.id().clone()).collect(),
        false => repair.instances.iter().map(Target::id).collect::<Result<_, _>>()?,
    };
    if ids.is_empty() {
        println!("There are no instances to repair.");
    }
    // One for all, so that what instances share is read once.
    let options = RepairOptions { report_only: repair.check, ..RepairOptions::default() };
    let answers = Answers::default();
    let mut failed = false;
    // One after another, so that their questions don't mix.
    for instance in ids {
        if interrupt::pressed() {
            break;
        }
        let id = typed(&instance);
        let game = launcher.instances().get(&instance)?.game();
        let (on_event, events) = events();
        let job = launcher.repair(instance, options.clone(), on_event);
        match follow(job, events, &answers)? {
            Ok(repaired) => {
                let data = &launcher.dirs().data;
                println!("{}", print::repaired(&id, &repaired, &game, data));
                failed |= !repaired.is_whole();
            }
            // Asked about them all, one that was never installed has nothing to repair.
            Err(RepairError::NotInstalled(_)) if every => {
                println!("{id} isn't installed yet, so there is nothing to repair.");
            }
            Err(error) => {
                eprintln!("error: {id} can't be repaired: {error}");
                failed = true;
            }
        }
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

fn launch(launcher: &Launcher, launch: args::Launch) -> Result<ExitCode, Fail> {
    let instance = launch.instance.id()?;
    let id = typed(&instance);
    let server_account =
        || format!("{id} is a server, which plays with no account: leave out --account").into();
    let player = match &launch.account {
        Some(_) if launcher.instances().get(&instance)?.spec()?.game.side == Side::Server => {
            return Err(server_account());
        }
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
    let job = launcher.launch(instance, options, on_event);
    let answers = Answers {
        backups: &launch.backups,
        update,
        optional: launch.optional,
        track: launch.track,
        quiet: launch.quiet,
        ..Answers::default()
    };
    let played = match follow(job, events, &answers)? {
        Err(LaunchError::ServerAccount) => return Err(server_account()),
        played => played?,
    };
    match &played.update {
        Some(Ok(updated)) => eprintln!("{}", print::updated(&id, updated)),
        Some(Err(error)) => eprintln!("The update failed, so it was played as it was: {error}"),
        None => {}
    }
    match (played.online, signed_in) {
        (Some(true) | None, _) => {}
        (Some(false), true) => {
            eprintln!("Mojang couldn't be reached, so this was offline: servers can't be joined.")
        }
        (Some(false), false) => {
            eprintln!("The placeholder played offline: servers can't be joined.")
        }
    }
    Ok(match played.status.success() {
        true => ExitCode::SUCCESS,
        false => {
            eprintln!("Its log: {}", played.log.display());
            ExitCode::FAILURE
        }
    })
}

fn export(launcher: &Launcher, export: args::Export) -> Result<ExitCode, Fail> {
    let instance = export.instance.id()?;
    let id = typed(&instance);
    let kind = match (export.online, export.standalone) {
        (true, _) => ExportKind::Online,
        (_, true) => ExportKind::Standalone,
        _ => ExportKind::Launcher,
    };
    let binary = match export.with_binary {
        true => Some(std::env::current_exe().map_err(|e| format!("this sunset isn't found: {e}"))?),
        false => None,
    };
    let options = ExportOptions {
        kind,
        binary,
        accept_eula: export.accept_eula,
        config: export.config,
        pin: export.pin,
    };
    let (on_event, events) = events();
    let job = launcher.export(instance, export.folder, options, on_event);
    let exported = match follow(job, events, &Answers::default())? {
        Err(ExportError::NotInstalled) => {
            let error = format!("{id} isn't installed yet");
            return Err(format!("{error}: `sunset update {id}` installs it").into());
        }
        Err(ExportError::Blocked(blockers)) => {
            let error = format!("{id}'s versions don't come to a server");
            return Err(format!("{error}:\n{}", print::blockers(&blockers).trim_end()).into());
        }
        exported => exported?,
    };
    // As it can be given to `sunset launch`.
    let folder = match InstanceId::portable(&exported.folder) {
        Ok(portable) => typed(&portable),
        _ => exported.folder.display().to_string(),
    };
    println!("{}", print::exported(&id, &folder, &exported, export.accept_eula));
    Ok(ExitCode::SUCCESS)
}

fn rollback(launcher: &Launcher, rollback: args::Rollback) -> Result<ExitCode, Fail> {
    let instance = rollback.instance.id()?;
    let id = typed(&instance);
    let (on_event, events) = events();
    let job = launcher.rollback(instance, on_event);
    let answers = Answers { backups: &rollback.backups, ..Answers::default() };
    let rolled_back = follow(job, events, &answers)??;
    println!("{}", print::rolled_back(&id, &rolled_back));
    Ok(match rolled_back {
        RolledBack::Done(_) => ExitCode::SUCCESS,
        RolledBack::NotBackedUp(_) | RolledBack::Unanswered => ExitCode::FAILURE,
    })
}

fn resume(launcher: &Launcher, instance: &Target) -> Result<ExitCode, Fail> {
    let instance = instance.id()?;
    let id = typed(&instance);
    let (on_event, events) = events();
    let job = launcher.resume(instance, on_event);
    let answers = Answers::default();
    match follow(job, events, &answers)?? {
        true => println!("{id} is updated again, from its next update or launch."),
        false => println!("{id} wasn't held: nothing changed."),
    }
    Ok(ExitCode::SUCCESS)
}
