// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use sunset_store::Store;
use sunset_types::{Lock, Spec};

use crate::claim::Journal;
use crate::id::real;
use crate::{Claim, Error, InstanceId, edit, file};

/// `<data>/instances`.
#[derive(Debug, Clone)]
pub struct Instances {
    folder: PathBuf,
    backups: PathBuf,
}

impl Instances {
    pub fn open(data: &Path) -> Result<Self, Error> {
        let folder = data.join("instances");
        fs::create_dir_all(&folder).map_err(file::error(&folder))?;
        Ok(Self { folder, backups: data.join("backups") })
    }

    /// All of them, by id. One whose files can't be read is included, and says
    /// so when they are.
    pub fn list(&self) -> Result<Vec<Instance>, Error> {
        let error = || file::error(&self.folder);
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.folder).map_err(error())? {
            let name = entry.map_err(error())?.file_name();
            if let Some(Ok(id)) = name.to_str().map(str::parse)
                && let Ok(instance) = self.get(&id)
            {
                found.push(instance);
            }
        }
        found.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(found)
    }

    /// One in `<data>/instances`, or a portable one in its folder.
    pub fn get(&self, id: &InstanceId) -> Result<Instance, Error> {
        let instance = self.instance(id.clone());
        match instance.spec_path().is_file() {
            true => Ok(instance),
            false => Err(Error::Missing(id.clone())),
        }
    }

    fn instance(&self, id: InstanceId) -> Instance {
        match (id.name(), id.folder()) {
            (Some(name), _) => {
                let (folder, backups) = (self.folder.join(name), self.backups.join(name));
                Instance { game: folder.join("game"), own: folder.clone(), folder, backups, id }
            }
            (None, Some(folder)) => Instance::portable(id.clone(), folder),
            (None, None) => unreachable!("an id is one or the other"),
        }
    }

    /// The portable instance that `from`, a folder, is in or is: the first
    /// folder upward with [`OURS`]`/instance.toml`. `None` if there is none.
    pub fn portable_around(&self, from: &Path) -> Result<Option<Instance>, Error> {
        let start = real(from).map_err(file::error(from))?;
        for folder in start.ancestors() {
            if folder.join(OURS).join(SPEC).is_file() {
                let id = InstanceId::portable(folder).map_err(file::error(folder))?;
                return self.get(&id).map(Some);
            }
        }
        Ok(None)
    }

    /// A new instance, with an id made from its name.
    pub fn create(&self, spec: &Spec) -> Result<Instance, Error> {
        self.create_with(spec, &[])
    }

    /// A new instance, with these files in its game directory: their names, and
    /// what is in them.
    pub fn create_with(&self, spec: &Spec, files: &[(&str, &str)]) -> Result<Instance, Error> {
        let text = edit::render(spec)?;
        // Made elsewhere first, so that there is never half an instance.
        let part = file::part_path(&self.folder);
        let made = self.make(&part, spec, &text, files);
        if made.is_err() {
            let _ = fs::remove_dir_all(&part);
        }
        made
    }

    fn make(
        &self,
        part: &Path,
        spec: &Spec,
        text: &str,
        files: &[(&str, &str)],
    ) -> Result<Instance, Error> {
        let game = part.join("game");
        fs::create_dir_all(&game).map_err(file::error(&game))?;
        for (name, contents) in files {
            file::write(&game.join(name), contents)?;
        }
        file::write(&part.join(SPEC), text)?;
        for id in InstanceId::candidates(&spec.name) {
            let to = self.folder.join(id.name().expect("a candidate is a name"));
            let exists = || fs::symlink_metadata(&to).is_ok();
            if exists() {
                continue;
            }
            match fs::rename(part, &to) {
                Ok(()) => {
                    file::sync(&self.folder)?;
                    return Ok(self.instance(id));
                }
                // Another launcher was faster.
                Err(_) if exists() => {}
                Err(e) => return Err(file::error(&to)(e)),
            }
        }
        unreachable!("the candidates don't end")
    }

    /// A new portable instance in `folder`, which is made if it isn't there,
    /// with these files in it as [`create_with`](Self::create_with) has
    /// them, in place of any there. A folder that has [`OURS`] already is
    /// refused: it's an instance already, or that's the user's.
    pub fn create_in(
        &self,
        folder: &Path,
        spec: &Spec,
        files: &[(&str, &str)],
    ) -> Result<Instance, Error> {
        let text = edit::render(spec)?;
        fs::create_dir_all(folder).map_err(file::error(folder))?;
        let id = InstanceId::portable(folder).map_err(file::error(folder))?;
        let instance = self.instance(id);
        let taken = || fs::symlink_metadata(&instance.own).is_ok();
        let refuse = || match instance.spec_path().is_file() {
            true => Error::Exists(instance.game.clone()),
            false => Error::Ours(instance.game.clone()),
        };
        if taken() {
            return Err(refuse());
        }
        // Made elsewhere first, so that there is never half an instance. The
        // files may come first: they are only what the game reads.
        let part = file::part_path(&instance.game);
        let made = (|| {
            fs::create_dir(&part).map_err(file::error(&part))?;
            file::write(&part.join(SPEC), &text)?;
            for (name, contents) in files {
                file::write(&instance.game.join(name), contents)?;
            }
            // Renaming would replace an empty folder.
            if taken() {
                return Err(refuse());
            }
            file::rename(&part, &instance.own)?;
            file::sync(&instance.game)
        })();
        if made.is_err() {
            let _ = fs::remove_dir_all(&part);
        }
        made.map(|()| instance)
    }
}

/// What a portable instance's folder has its launcher files in, and what
/// nothing else of its, a pack's or the server's, can be called at its top.
pub const OURS: &str = "sunset";
const SPEC: &str = "instance.toml";

/// An instance that can be read. [`claim`](Self::claim) it to change it.
#[derive(Debug, Clone)]
pub struct Instance {
    pub(crate) id: InstanceId,
    /// `<data>/instances/<id>`, or a portable one's.
    pub(crate) folder: PathBuf,
    /// Where the launcher's files are: `folder`, or a portable one's
    /// [`OURS`].
    pub(crate) own: PathBuf,
    /// The game directory: `folder/game`, or a portable one's `folder`.
    pub(crate) game: PathBuf,
    /// Of its worlds. Only there once there is one.
    pub(crate) backups: PathBuf,
}

impl Instance {
    pub(crate) fn portable(id: InstanceId, folder: &Path) -> Self {
        let own = folder.join(OURS);
        let backups = own.join("backups");
        Self { folder: folder.to_owned(), game: folder.to_owned(), own, backups, id }
    }

    pub fn id(&self) -> &InstanceId {
        &self.id
    }

    /// `<data>/instances/<id>`, or a portable one's own folder.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where the launcher keeps its files for it, `logs/` among them: its
    /// folder, or a portable one's [`OURS`].
    pub fn own(&self) -> &Path {
        &self.own
    }

    /// The game directory: `game/` in its folder, or a portable one's folder.
    pub fn game(&self) -> PathBuf {
        self.game.clone()
    }

    pub fn is_portable(&self) -> bool {
        self.id.folder().is_some()
    }

    pub fn spec(&self) -> Result<Spec, Error> {
        let spec = file::read_toml(&self.spec_path())?;
        spec.ok_or_else(|| Error::Missing(self.id.clone()))
    }

    /// `None` if nothing has been installed yet.
    pub fn lock(&self) -> Result<Option<Lock>, Error> {
        // A journal that hasn't been carried out yet already counts. It's read
        // first: it only goes away once the lock has what's in it.
        match self.journal()? {
            Some(journal) => Ok(Some(journal.lock)),
            None => file::read_toml(&self.lock_path()),
        }
    }

    /// What a rollback would go back to.
    pub fn previous(&self) -> Result<Option<Lock>, Error> {
        match self.journal()? {
            Some(journal) => Ok(journal.prev),
            None => file::read_toml(&self.prev_path()),
        }
    }

    /// Keeps every other job and launcher from changing it, until the claim is
    /// dropped. Fails with [`Error::Busy`] if one already does, and with
    /// [`Error::BadFiles`] if a commit can't be finished until those have been
    /// downloaded again, which needs no claim.
    pub fn claim(&self, store: &Store) -> Result<Claim, Error> {
        Claim::new(self.clone(), store)
    }

    pub(crate) fn journal(&self) -> Result<Option<Journal>, Error> {
        file::read_toml(&self.journal_path())
    }

    pub(crate) fn spec_path(&self) -> PathBuf {
        self.own.join(SPEC)
    }

    pub(crate) fn lock_path(&self) -> PathBuf {
        self.own.join("instance.lock")
    }

    pub(crate) fn prev_path(&self) -> PathBuf {
        self.own.join("instance.lock.prev")
    }

    pub(crate) fn journal_path(&self) -> PathBuf {
        self.own.join("instance.journal")
    }

    pub(crate) fn placed_path(&self) -> PathBuf {
        self.own.join("instance.placed")
    }

    pub(crate) fn busy_path(&self) -> PathBuf {
        self.own.join("instance.busy")
    }

    /// Whether it was deleted in the meantime.
    pub(crate) fn is_gone(&self) -> bool {
        matches!(fs::metadata(self.spec_path()), Err(e) if e.kind() == ErrorKind::NotFound)
    }
}
