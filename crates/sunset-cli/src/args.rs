// SPDX-License-Identifier: GPL-2.0-or-later
//! What the command line says.

use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use sunset_core::WhenToUpdate;

use crate::target::Target;

/// Minecraft instances that keep up with the latest version.
#[derive(Debug, Parser)]
#[command(name = "sunset", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Where files that only a person can download (as some CurseForge authors
    /// wish) are looked for once they're downloaded, instead of the folder a
    /// browser saves to.
    #[arg(long, global = true, value_name = "FOLDER")]
    pub downloads: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Make a new instance, to play or, with --server, to run a server. The
    /// first launch installs it.
    New(New),
    /// Show the instances.
    List,
    /// Show what an instance has: its game, loader, modpack, mods, resource
    /// packs and shader packs, with their versions, and why any isn't running.
    Show {
        /// Its id, or the path to its folder if it has one of its own, as `sunset
        /// list` shows it.
        instance: Target,
    },
    /// Search Modrinth and CurseForge for mods, modpacks, resource packs and
    /// shader packs, and say how to add each.
    Search(Search),
    /// Add mods, resource packs, shader packs or a modpack from Modrinth or
    /// CurseForge, or files of your own, to an instance. The next update
    /// installs them.
    Add(Add),
    /// Take mods, resource packs, shader packs or the modpack off an instance.
    /// The next update removes their files.
    Remove(Remove),
    /// Turn mods, resource packs or shader packs off without taking them off
    /// the instance, the modpack's own mods among them. The next update takes
    /// their files out.
    Disable(Toggle),
    /// Turn mods, resource packs or shader packs back on, the modpack's own
    /// mods among them. The next update puts their files back.
    Enable(Toggle),
    /// Mark mods, or the modpack, as droppable or required, over the guess made
    /// from what their platforms say. An instance that follows the latest
    /// version never moves to one that a required mod doesn't run on yet.
    Mark(Mark),
    /// Give an instance a mod loader, change it, or take it away. The next
    /// update installs it.
    Loader(SetLoader),
    /// Change the Minecraft version an instance plays, or follows. The next
    /// update installs it, backing its worlds up first.
    Game(SetGame),
    /// Show an instance's modpack, choose its optional files again, or take it
    /// away. `sunset add` gives an instance a modpack.
    Pack(Pack),
    /// Delete an instance for good, its worlds and their backups with it. A
    /// server in a folder of its own only loses the launcher's files, and keeps
    /// its own. What it would delete is said, and asked about first.
    Delete(Delete),
    /// Check instances for updates, and make them.
    Update(Update),
    /// Play an instance, or run a server in the foreground, updating it first or
    /// afterwards as `at-launch` says.
    Launch(Launch),
    /// Put a server into a folder of its own, with start scripts that run `sunset
    /// launch` on it, or with --standalone, its own jars with Java. A client instance gives the
    /// server that fits it: its mods that run on servers, and its pack's server
    /// files.
    Export(Export),
    /// Go back to what an instance had before its last update, and hold it
    /// there. Worlds aren't rolled back, but are backed up first if the game
    /// version changes. Rolling back again goes forward again.
    Rollback(Rollback),
    /// Read everything instances use, as installed, and put back what isn't as
    /// it should be: their mods and packs, in the launcher's store and in their
    /// folders, the game's files, the loader's and Java. It doesn't update them.
    Repair(Repair),
    /// Let a rolled back instance be updated again.
    Resume {
        /// Its id, or the path to its folder if it has one of its own, as `sunset
        /// list` shows it.
        instance: Target,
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
    #[arg(long, conflicts_with_all = ["game", "pack"])]
    pub snapshots: bool,
    /// Play this modpack: a Modrinth pack's slug or id, a CurseForge pack's
    /// `cf:<id>` or `cf:<slug>`, or its page on either site. The game version
    /// follows the pack's, unless --game pins it, and the loader is the one the
    /// pack runs on, unless --loader says.
    #[arg(long, value_name = "PACK")]
    pub pack: Option<String>,
    /// The loader that runs its mods. Without one, it runs vanilla.
    #[arg(long, value_enum)]
    pub loader: Option<LoaderArg>,
    /// Who plays it (a name or an id), instead of the default account.
    #[arg(long, conflicts_with = "server")]
    pub account: Option<String>,
    /// Make a dedicated server. Minecraft's EULA is asked about first.
    #[arg(long)]
    pub server: bool,
    /// Accept Minecraft's EULA for the server, without being asked.
    #[arg(long, requires = "server")]
    pub accept_eula: bool,
    /// Make the server in this folder of its own, where it runs, instead of
    /// among the launcher's. It can be one a server ran in already: its world,
    /// mods and server.properties are kept. The launcher's files for it go in
    /// its sunset/ folder.
    #[arg(long = "in", value_name = "FOLDER", requires = "server")]
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LoaderArg {
    Fabric,
}

#[derive(Debug, Args)]
pub struct Add {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// Each a Modrinth project's slug or id (`mr:<id>` too), a CurseForge
    /// project's `cf:<id>` or `cf:<slug>`, or its page on modrinth.com or
    /// curseforge.com. A CurseForge slug is only unique for one kind, which can
    /// be said: `cf:mod:<slug>`, or `modpack`, `resourcepack`, `shaderpack`
    /// (`m`, `mp`, `rp`, `sp`); without one, a mod is looked for first. An
    /// instance has one modpack at most; it gives a vanilla instance its loader,
    /// and the game version follows it unless it's pinned. Or a file's path
    /// (one ending in .jar or .zip, or with a / in it): a Fabric mod's .jar, or
    /// a resource or shader pack's .zip. It's copied into the launcher's store,
    /// and takes the place of a .jar added before that is the same mod.
    #[arg(required = true, value_name = "PROJECT")]
    pub projects: Vec<String>,
    /// Whether the files of the user's own that Modrinth or CurseForge has
    /// follow their projects there (all) or stay as they are (none), instead
    /// of choosing in a list. Without a terminal, they stay as they are for
    /// now, and are asked about again.
    #[arg(long, value_enum, value_name = "WHICH")]
    pub track: Option<Track>,
}

#[derive(Debug, Args)]
pub struct Search {
    /// What to look for.
    #[arg(required = true, value_name = "WORDS")]
    pub words: Vec<String>,
    /// Only this kind of project.
    #[arg(long, value_enum)]
    pub kind: Option<KindArg>,
    /// Only what fits this instance (its id, or the path to its folder): what
    /// has a version for its game version, and for mods and modpacks, runs on
    /// its loader.
    #[arg(long = "for", value_name = "INSTANCE")]
    pub fits: Option<Target>,
    /// Only search Modrinth.
    #[arg(long, conflicts_with = "curseforge")]
    pub modrinth: bool,
    /// Only search CurseForge.
    #[arg(long)]
    pub curseforge: bool,
    /// How many to show from each, at most.
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u32).range(1..=50))]
    pub limit: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    #[value(alias = "m")]
    Mod,
    #[value(alias = "mp")]
    Modpack,
    #[value(name = "resourcepack", alias = "rp")]
    ResourcePack,
    #[value(name = "shaderpack", aliases = ["shader", "sp"])]
    ShaderPack,
}

#[derive(Debug, Args)]
pub struct Remove {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// Each as `sunset add` takes it, or as `sunset show` lists it: by its key,
    /// its file's name, or a mod's id. What the instance has is found without
    /// looking it up. The modpack's own mods, and mods that are there because
    /// another needs them, can't be taken off. If one can't be, none are.
    #[arg(required = true, value_name = "PROJECT")]
    pub projects: Vec<String>,
}

#[derive(Debug, Args)]
pub struct Toggle {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// Each as `sunset remove` takes it: as `sunset add` takes it, or by its key,
    /// its file's name, or a mod's id. A mod is turned off or on wherever the
    /// instance has it, in the modpack and among the mods added to it. The
    /// modpack itself, and mods that are there because another needs them,
    /// can't be. If one can't be, none are.
    #[arg(required = true, value_name = "PROJECT")]
    pub projects: Vec<String>,
}

#[derive(Debug, Args)]
pub struct Mark {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// `droppable`: it can be left out while it has no version for the game,
    /// as it changes nothing in the worlds. `required`: it can't, as it adds
    /// blocks, items or anything else the worlds keep. `auto`: guessed again.
    #[arg(value_enum)]
    pub how: MarkArg,
    /// Each as `sunset remove` takes it: as `sunset add` takes it, or by its key,
    /// its file's name, or a mod's id. The modpack's own mods and mods that are
    /// there because another needs them can't be marked, but the modpack can.
    /// If one can't be, none are.
    #[arg(required = true, value_name = "PROJECT")]
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MarkArg {
    Droppable,
    Required,
    #[value(alias = "guess")]
    Auto,
}

#[derive(Debug, Args)]
pub struct Delete {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// Delete it without asking, which is needed without a terminal.
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct SetLoader {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// What runs its mods. With none, it runs vanilla, and its mods are kept
    /// for when it has a loader again.
    #[arg(value_enum)]
    pub loader: LoaderChoice,
    /// Stay on this loader version, instead of following the latest.
    #[arg(long, value_name = "VERSION")]
    pub version: Option<String>,
}

#[derive(Debug, Args)]
pub struct SetGame {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    /// `latest` to follow the latest release, `snapshot` to follow the latest
    /// snapshot, `pack` to follow its modpack, or a version to stay on, such as
    /// `1.21.4`.
    #[arg(value_name = "VERSION")]
    pub game: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LoaderChoice {
    Fabric,
    #[value(alias = "vanilla")]
    None,
}

#[derive(Debug, Args)]
pub struct Pack {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    #[command(subcommand)]
    pub action: Option<PackAction>,
}

#[derive(Debug, Subcommand)]
pub enum PackAction {
    /// Show it. This is what `sunset pack <instance>` does on its own.
    Show,
    /// Choose again which of the installed version's optional files are
    /// installed, in a list. The next update installs or removes them.
    Optional {
        /// Turn all or none of them on, without a list.
        #[arg(value_enum)]
        which: Option<Optional>,
    },
    /// Take the modpack away; the next update removes its mods and files. A
    /// game version that followed it stays on the one installed.
    Remove,
}

#[derive(Debug, Args)]
pub struct Rollback {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
    #[command(flatten)]
    pub backups: Backups,
}

#[derive(Debug, Args)]
pub struct Update {
    /// Their ids, or the paths to their folders if they have folders of their own,
    /// as `sunset list` shows them. Without any, all it shows.
    pub instances: Vec<Target>,
    #[command(flatten)]
    pub backups: Backups,
    /// Install all or none of a pack's optional files that weren't chosen
    /// before, instead of choosing them in a list. Without a terminal, all are.
    #[arg(long, value_enum, value_name = "WHICH")]
    pub optional: Option<Optional>,
    /// Whether the files of the user's own that Modrinth or CurseForge has
    /// follow their projects there (all) or stay as they are (none), instead
    /// of choosing in a list. Without a terminal, they stay as they are for
    /// now, and are asked about again.
    #[arg(long, value_enum, value_name = "WHICH")]
    pub track: Option<Track>,
}

#[derive(Debug, Args)]
pub struct Repair {
    /// Their ids, or the paths to their folders if they have folders of their own,
    /// as `sunset list` shows them. Without any, all it shows that are installed.
    pub instances: Vec<Target>,
    /// Only say what isn't as it should be, changing and downloading nothing.
    #[arg(long)]
    pub check: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Optional {
    All,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Track {
    All,
    None,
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
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it.
    pub instance: Target,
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
    /// Install all or none of a pack's optional files that weren't chosen
    /// before, instead of choosing them in a list. Without a terminal, all are.
    #[arg(long, value_enum, value_name = "WHICH")]
    pub optional: Option<Optional>,
    /// Whether the files of the user's own that Modrinth or CurseForge has
    /// follow their projects there (all) or stay as they are (none), instead
    /// of choosing in a list. Without a terminal, they stay as they are for
    /// now, and are asked about again.
    #[arg(long, value_enum, value_name = "WHICH")]
    pub track: Option<Track>,
}

#[derive(Debug, Args)]
pub struct Export {
    /// Its id, or the path to its folder if it has one of its own, as `sunset list`
    /// shows it. It has to be installed, unless --online is given.
    pub instance: Target,
    /// Where the server goes. It mustn't be there yet.
    pub folder: PathBuf,
    /// Accept Minecraft's EULA for whoever runs the server, in its `eula.txt`.
    /// Without this, the server asks for it when it's first started.
    #[arg(long)]
    pub accept_eula: bool,
    /// For a client, take its `config/` along, but not what its pack has
    /// otherwise for a server, or only for clients. A server's is always taken.
    #[arg(long)]
    pub config: bool,
    /// Put a copy of this `sunset` into the folder, in sunset/bin/, which its
    /// start scripts run over one on the PATH. It runs on computers like this
    /// one.
    #[arg(long, conflicts_with = "standalone")]
    pub with_binary: bool,
    /// Put only sunset/instance.toml into the folder: the server is installed
    /// online when `sunset launch` first starts it, with what is newest then. A
    /// client's follows what the client follows.
    #[arg(long, conflicts_with_all = ["standalone", "accept_eula", "config"])]
    pub online: bool,
    /// Make a folder that runs with Java alone, without the launcher, as well as
    /// with it: Mojang's server jar and the loader's go in it too, and its start
    /// scripts run them. The launcher keeps them up to date when it updates the
    /// server.
    #[arg(long)]
    pub standalone: bool,
    /// Pin the game, loader, pack and mods in the folder's instance.toml to the
    /// versions the instance has installed. Without this, the server follows
    /// what the instance follows, and its updates can take newer versions.
    #[arg(long)]
    pub pin: bool,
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
    fn instances_are_ids_or_paths() {
        assert!(Cli::try_parse_from(["sunset", "launch", ".x"]).is_err());
        let cli = Cli::try_parse_from(["sunset", "launch", "../x"]).unwrap();
        let Command::Launch(launch) = cli.command else { panic!() };
        assert!(matches!(launch.instance, Target::Folder(_)));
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
    fn pack_takes_an_action_after_the_instance() {
        let cli = Cli::try_parse_from(["sunset", "pack", "x"]).unwrap();
        let Command::Pack(pack) = cli.command else { panic!() };
        assert!(pack.action.is_none());
        let cli = Cli::try_parse_from(["sunset", "pack", "x", "optional", "none"]).unwrap();
        let Command::Pack(pack) = cli.command else { panic!() };
        assert!(matches!(pack.action, Some(PackAction::Optional { which: Some(Optional::None) })));
    }

    #[test]
    fn servers_have_no_account() {
        let new = |args: &[&str]| Cli::try_parse_from([&["sunset", "new", "x"], args].concat());
        assert!(new(&["--server", "--account", "a"]).is_err());
        assert!(new(&["--accept-eula"]).is_err());
        let Command::New(new) = new(&["--server", "--accept-eula"]).unwrap().command else {
            panic!()
        };
        assert!(new.server && new.accept_eula);
        assert!(Cli::try_parse_from(["sunset", "new", "x", "--in", "here"]).is_err());
        let cli = Cli::try_parse_from(["sunset", "new", "x", "--server", "--in", "here"]);
        let Command::New(new) = cli.unwrap().command else { panic!() };
        assert_eq!(new.folder.as_deref(), Some(std::path::Path::new("here")));
    }

    #[test]
    fn searches_name_kinds_shortly() {
        let cli = Cli::try_parse_from(["sunset", "search", "fresh", "anim", "--kind", "rp"]);
        let Command::Search(search) = cli.unwrap().command else { panic!() };
        assert_eq!(search.words, ["fresh", "anim"]);
        assert_eq!((search.kind, search.limit), (Some(KindArg::ResourcePack), 10));
        let both = ["sunset", "search", "x", "--modrinth", "--curseforge"];
        assert!(Cli::try_parse_from(both).is_err());
        assert!(Cli::try_parse_from(["sunset", "search", "x", "--limit", "0"]).is_err());
    }

    #[test]
    fn vanilla_is_none() {
        let cli = Cli::try_parse_from(["sunset", "loader", "x", "vanilla"]).unwrap();
        let Command::Loader(set) = cli.command else { panic!() };
        assert_eq!(set.loader, LoaderChoice::None);
    }
}
