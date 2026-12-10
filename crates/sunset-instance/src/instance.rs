// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use sunset_store::Store;
use sunset_types::{Lock, Spec};

use crate::claim::Journal;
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

    pub fn get(&self, id: &InstanceId) -> Result<Instance, Error> {
        let instance = self.instance(id.clone());
        match instance.spec_path().is_file() {
            true => Ok(instance),
            false => Err(Error::Missing(id.clone())),
        }
    }

    fn instance(&self, id: InstanceId) -> Instance {
        let name = id.as_str();
        Instance { folder: self.folder.join(name), backups: self.backups.join(name), id }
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
        file::write(&part.join("instance.toml"), text)?;
        for id in InstanceId::candidates(&spec.name) {
            let to = self.folder.join(id.as_str());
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
}

/// An instance that can be read. [`claim`](Self::claim) it to change it.
#[derive(Debug, Clone)]
pub struct Instance {
    pub(crate) id: InstanceId,
    pub(crate) folder: PathBuf,
    /// Of its worlds. Only there once there is one.
    pub(crate) backups: PathBuf,
}

impl Instance {
    pub fn id(&self) -> &InstanceId {
        &self.id
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The game directory.
    pub fn game(&self) -> PathBuf {
        self.folder.join("game")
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
        self.folder.join("instance.toml")
    }

    pub(crate) fn lock_path(&self) -> PathBuf {
        self.folder.join("instance.lock")
    }

    pub(crate) fn prev_path(&self) -> PathBuf {
        self.folder.join("instance.lock.prev")
    }

    pub(crate) fn journal_path(&self) -> PathBuf {
        self.folder.join("instance.journal")
    }

    pub(crate) fn placed_path(&self) -> PathBuf {
        self.folder.join("instance.placed")
    }

    pub(crate) fn busy_path(&self) -> PathBuf {
        self.folder.join("instance.busy")
    }

    /// Whether it was deleted in the meantime.
    pub(crate) fn is_gone(&self) -> bool {
        matches!(fs::metadata(self.spec_path()), Err(e) if e.kind() == ErrorKind::NotFound)
    }
}
