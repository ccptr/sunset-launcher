// SPDX-License-Identifier: GPL-2.0-or-later
//! Ties the launcher together: where its files are, its settings, and the jobs
//! that do its work, which front ends start and follow through events.

mod add;
mod catalog;
mod dirs;
mod export;
mod game;
mod identify;
mod jobs;
mod launch;
mod loader;
mod mark;
mod meta;
mod pack;
mod pack_edit;
mod pick_up;
mod question;
mod remove;
mod repair;
mod rollback;
mod search;
mod settings;
mod sources;
mod standalone;
mod toggle;
mod update;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use add::{AddError, Added, Content, EULA, Made};
pub use dirs::Dirs;
pub use export::{ExportError, ExportKind, ExportOptions, Exported};
pub use game::{GameChoice, GameSet, SetGameError};
pub use identify::{Identified, Tracking};
pub use jobs::{Event, EventKind, JobCtx, JobHandle, JobId, Jobs, OnEvent, Panicked, Step};
pub use launch::{LaunchError, LaunchOptions, Played, Player, WhenToUpdate};
pub use loader::{LoaderSet, SetLoaderError};
pub use mark::{MarkError, Marked};
pub use pack_edit::{Chosen, PackError, Removed};
pub use question::{Ask, OptionalFile, Question, Wanted};
pub use remove::{RemoveError, Taken};
pub use repair::{Of, RepairError, RepairOptions, Repaired, StoredFile};
pub use rollback::RolledBack;
pub use search::{SearchError, SearchOptions, Searched};
pub use settings::{Backups, CurseForgeSettings, Settings};
pub use sources::{
    Found, Hit, Kind, Online, Project, Remote, RemoteFile, RemotePack, Search, Sources,
};
use sunset_instance::{InstanceId, Instances};
use sunset_net::Client;
use sunset_store::Store;
use sunset_types::{Droppable, LoaderSpec, Spec};
pub use toggle::{ToggleError, Toggled};
pub use update::{Changed, ManualDownload, Outcome, UnreadablePack, UpdateError, Updated};

/// How many jobs run at once.
const WORKERS: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(
        "there is no home folder to keep the launcher's files in: set SUNSET_DATA_DIR and SUNSET_CONFIG_DIR"
    )]
    NoHome,
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("{} can't be read: {why}", path.display())]
    Settings { path: PathBuf, why: String },
    #[error(transparent)]
    Instance(#[from] sunset_instance::Error),
    #[error(transparent)]
    Store(#[from] sunset_store::Error),
}

/// The launcher, opened. Clones share everything.
#[derive(Clone)]
pub struct Launcher {
    inner: Arc<Inner>,
}

struct Inner {
    dirs: Dirs,
    settings: Settings,
    net: Client,
    sources: Arc<dyn Sources>,
    store: Store,
    instances: Instances,
    jobs: Jobs,
}

impl Launcher {
    /// Makes the data folder if it isn't there yet. `settings.toml` is read once,
    /// here.
    pub fn open(dirs: Dirs, net: Client) -> Result<Self, CoreError> {
        let settings = Settings::load(&dirs.settings())?;
        let key = settings.curseforge_key();
        let sources = Arc::new(Online::new(net.clone(), dirs.data.join("meta"), key));
        Self::build(dirs, net, settings, sources)
    }

    /// With versions and files from somewhere else than the platforms.
    pub fn open_with(
        dirs: Dirs,
        net: Client,
        sources: Arc<dyn Sources>,
    ) -> Result<Self, CoreError> {
        let settings = Settings::load(&dirs.settings())?;
        Self::build(dirs, net, settings, sources)
    }

    fn build(
        dirs: Dirs,
        net: Client,
        settings: Settings,
        sources: Arc<dyn Sources>,
    ) -> Result<Self, CoreError> {
        let store = Store::open(&dirs.data)?;
        let instances = Instances::open(&dirs.data)?;
        let jobs = Jobs::new(WORKERS);
        let inner = Inner { dirs, settings, net, sources, store, instances, jobs };
        Ok(Self { inner: Arc::new(inner) })
    }

    /// Checks for updates to an instance, and applies them. The instance's
    /// files only change once everything is downloaded and backed up; until
    /// then, an error or cancelling leaves it as it was.
    pub fn update(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Updated, UpdateError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            update::update(&launcher, &claim, ctx)
        })
    }

    /// Makes an instance from `spec`, with the Modrinth pack `pack` (a slug, id
    /// or page) if given, as [`add`](Self::add) adds one. The first update or
    /// launch installs it. A server is made only if Minecraft's EULA is
    /// accepted when asked ([`Question::Eula`]), and its `eula.txt` says so.
    /// With `folder`, a server is made portable, in that folder, which may be
    /// one a server ran in already: its world and mods are kept.
    pub fn create(
        &self,
        spec: Spec,
        pack: Option<String>,
        folder: Option<PathBuf>,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Made, AddError>> {
        let launcher = self.clone();
        self.jobs().spawn(None, on_event, move |ctx| {
            add::create(&launcher, spec, pack.as_deref(), folder.as_deref(), ctx)
        })
    }

    /// Adds mods, resource packs, shader packs and a pack from Modrinth to an
    /// instance's `instance.toml`, by their slugs, ids or pages. If one can't be
    /// added, none are. The next update installs them. An instance has one pack
    /// at most. A pack gives a vanilla instance the loader it runs on, and makes
    /// a game version that isn't pinned follow the pack's.
    pub fn add(
        &self,
        id: InstanceId,
        wanted: Vec<String>,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Vec<Added>, AddError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            add::add(&launcher, &claim, &wanted, ctx)
        })
    }

    /// Takes mods, resource packs, shader packs or the pack out of an
    /// instance's `instance.toml`, named as [`add`](Self::add) names them, or by
    /// their keys, installed files' names or mod ids. What the instance has
    /// isn't looked up. If one can't be taken out, none are: the pack's own
    /// mods and other mods' dependencies can't be. The next update takes their
    /// files out. Taking the pack out leaves a game version that followed it
    /// on the one installed.
    pub fn remove(
        &self,
        id: InstanceId,
        wanted: Vec<String>,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Vec<Taken>, RemoveError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            remove::remove(&launcher, &claim, &wanted, ctx)
        })
    }

    /// Turns mods, resource packs or shader packs off, or with `on` back on, in
    /// an instance's `instance.toml`, named as [`remove`](Self::remove) names
    /// them. The pack's own mods can be too: they go into `[pack] disabled`. A
    /// mod goes by its mod id where that's known, so that every copy of it is
    /// turned off or on. If one can't be, none are: the pack itself and other
    /// mods' dependencies can't be. The next update does what it says.
    pub fn set_enabled(
        &self,
        id: InstanceId,
        wanted: Vec<String>,
        on: bool,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Vec<Toggled>, ToggleError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            toggle::toggle(&launcher, &claim, &wanted, on, ctx)
        })
    }

    /// Marks mods, or the pack, as droppable or required, or with
    /// [`Droppable::Auto`] leaves it to the guess again, named as
    /// [`remove`](Self::remove) names them. The pack's own mods can't be, nor
    /// other mods' dependencies, nor resource or shader packs, which never keep
    /// the game version from moving. If one can't be, none are. The next update
    /// goes by it.
    pub fn mark(
        &self,
        id: InstanceId,
        wanted: Vec<String>,
        droppable: Droppable,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Vec<Marked>, MarkError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            mark::mark(&launcher, &claim, &wanted, droppable, ctx)
        })
    }

    /// Makes `loader` what runs an instance's mods, or with `None` runs it
    /// vanilla, keeping its mods for later. An exact version is checked with
    /// Fabric first. The next update installs it.
    pub fn set_loader(
        &self,
        id: InstanceId,
        loader: Option<LoaderSpec>,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<LoaderSet, SetLoaderError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            loader::set_loader(&launcher, &claim, loader, ctx)
        })
    }

    /// Makes `choice` the Minecraft version an instance plays. An exact version
    /// is checked with Mojang first. The next update installs it, backing the
    /// worlds up first, as for any other new version.
    pub fn set_game(
        &self,
        id: InstanceId,
        choice: GameChoice,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<GameSet, SetGameError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            game::set_game(&launcher, &claim, choice, ctx)
        })
    }

    /// Asks again about all of the installed pack version's optional files,
    /// with those turned off unticked, and keeps the answer in `[pack]
    /// disabled` and `[pack] enabled`. The next update installs it.
    pub fn choose_optional(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Chosen, PackError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            pack_edit::choose_optional(&launcher, &claim, ctx)
        })
    }

    /// Takes an instance's pack away; the next update takes out its files. A
    /// game version that followed the pack stays on the one installed. `None`
    /// if it had no pack.
    pub fn remove_pack(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Option<Removed>, PackError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |_| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            pack_edit::remove(&claim)
        })
    }

    /// Goes back to what was installed before the last update, and holds the
    /// instance there until [`resume`](Self::resume). Rolling back again goes
    /// forward again, still held. Worlds aren't rolled back, but if the game
    /// version changes they are backed up first, as for an update.
    pub fn rollback(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<RolledBack, UpdateError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            rollback::rollback(&launcher, &claim, ctx)
        })
    }

    /// Lets updates go on after a rollback. Whether the instance was held.
    pub fn resume(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<bool, sunset_instance::Error>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |_| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            claim.resume(launcher.store())
        })
    }

    /// Searches the platforms for projects that can be added, each platform
    /// on its own: one that fails, or that can't be asked, doesn't keep the
    /// others from being searched. Narrowed to what fits an instance if
    /// [`SearchOptions::fits`] says, which waits for no job on it.
    pub fn search(
        &self,
        options: SearchOptions,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Searched, sunset_instance::Error>> {
        let launcher = self.clone();
        self.jobs().spawn(None, on_event, move |ctx| search::search(&launcher, &options, ctx))
    }

    /// Deletes an instance for good: its folder, worlds and all, and the
    /// backups of its worlds. A portable one only loses the launcher's files,
    /// backups among them, and the server's own stay. The files of the store
    /// that it used stay there. Once its `instance.toml` is gone, so is the
    /// instance: what is left of it, if anything couldn't be removed, is
    /// returned.
    pub fn delete(
        &self,
        id: InstanceId,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Vec<PathBuf>, sunset_instance::Error>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |_| {
            launcher.instances().get(&id)?.claim(launcher.store())?.delete()
        })
    }

    /// Reads everything the instance uses, as installed, and replaces what
    /// isn't as it should be (ARCHITECTURE.md, Repairing): the files of the
    /// store that the lock has, what was placed in `game/` from them, the
    /// game's version, its loader and Java, and a standalone server's own jars.
    /// It doesn't update, and the lock stays as it is. With
    /// [`RepairOptions::report_only`] it changes nothing, and only says.
    pub fn repair(
        &self,
        id: InstanceId,
        options: RepairOptions,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Repaired, RepairError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            repair::repair(&launcher, &claim, &options, ctx)
        })
    }

    /// Plays an instance, as ARCHITECTURE.md (Launching) says: signs in, updates
    /// as `at-launch` or `options` say, and starts the game. The job runs until
    /// the game has ended, keeping the instance for itself; cancelling it ends
    /// the game. A launch-time update that fails doesn't stop the launch. A
    /// server signs in to nothing, takes commands through the [`Console`] in
    /// [`EventKind::Running`], and is sent `stop` when the job is cancelled.
    ///
    /// [`Console`]: sunset_launch::Console
    pub fn launch(
        &self,
        id: InstanceId,
        options: LaunchOptions,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Played, LaunchError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            launch::launch(&launcher, &claim, &options, ctx)
        })
    }

    /// Makes a server in the folder `to`, which isn't there yet, that runs
    /// without the launcher and without a network, with the instance's versions
    /// as installed: its jars and libraries, its mods and its pack's files for a
    /// server, and scripts that start it. A server's folder, worlds and all, is
    /// copied; a client's mods that run only on clients are left out, and its
    /// worlds aren't taken. Java isn't in it. Until it's finished, nothing is
    /// at `to`.
    pub fn export(
        &self,
        id: InstanceId,
        to: PathBuf,
        options: ExportOptions,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> JobHandle<Result<Exported, ExportError>> {
        let launcher = self.clone();
        self.jobs().spawn(Some(id.clone()), on_event, move |ctx| {
            let claim = launcher.instances().get(&id)?.claim(launcher.store())?;
            export::export(&launcher, &claim, &to, &options, ctx)
        })
    }

    pub fn dirs(&self) -> &Dirs {
        &self.inner.dirs
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    pub fn net(&self) -> &Client {
        &self.inner.net
    }

    pub fn sources(&self) -> &dyn Sources {
        &*self.inner.sources
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub fn instances(&self) -> &Instances {
        &self.inner.instances
    }

    pub fn jobs(&self) -> &Jobs {
        &self.inner.jobs
    }
}

fn file_error(path: &Path) -> impl FnOnce(io::Error) -> CoreError {
    let path = path.to_owned();
    |source| CoreError::File { path, source }
}
