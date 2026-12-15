// SPDX-License-Identifier: GPL-2.0-or-later
//! Deleting an instance.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::{Claim, Error, Instance, file};

impl Instance {
    /// Where the backups of its worlds are, once there are any: in the data
    /// folder's `backups/`, or a portable one's [`OURS`](crate::OURS).
    pub fn backups_folder(&self) -> &Path {
        &self.backups
    }
}

impl Claim {
    /// Deletes the instance: its folder, worlds and all, and its worlds'
    /// backups. A portable one only loses the launcher's files, in its
    /// [`OURS`](crate::OURS), backups among them; the server's own, its world
    /// among them, stay. The moment `instance.toml` is gone, so is the
    /// instance, even if the rest can't be removed: what is left is returned.
    pub fn delete(self) -> Result<Vec<PathBuf>, Error> {
        file::remove(&self.spec_path())?;
        let busy = self.busy_path();
        let mut left = Vec::new();
        // Everything but the file that keeps others away, which goes last.
        match fs::read_dir(&self.own) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path != busy && remove(&path).is_err() {
                        left.push(path);
                    }
                }
            }
            Err(_) => left.push(self.own.clone()),
        }
        let backups = self.backups.clone();
        if !backups.starts_with(&self.own) && remove(&backups).is_err() {
            left.push(backups);
        }
        let own = self.own.clone();
        // Windows doesn't remove a file that is open.
        drop(self);
        if left.is_empty() && remove(&own).is_err() {
            left.push(own);
        }
        Ok(left)
    }
}

/// A file, a link, or a folder with all that is in it, following no links.
/// Nothing there is no error.
fn remove(path: &Path) -> std::io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use sunset_store::Store;
    use sunset_types::{GamePolicy, GameSpec, Side, Spec};

    use super::*;
    use crate::{Instances, OURS};

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn spec(side: Side) -> Spec {
        Spec {
            name: "Test".into(),
            account: None,
            game: GameSpec {
                runtime: "java".into(),
                side,
                policy: GamePolicy::LatestRelease,
                version: None,
                april_fools: false,
                standalone: false,
            },
            loader: None,
            pack: None,
            mods: Vec::new(),
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
            java: Default::default(),
            updates: Default::default(),
            backups: Default::default(),
        }
    }

    fn dir(name: &str) -> Dir {
        let dir = Dir(std::env::temp_dir().join(format!("sunset-{name}-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        dir
    }

    #[test]
    fn an_instance_goes_with_its_backups() {
        let dir = dir("delete");
        let (instances, store) = (Instances::open(&dir.0).unwrap(), Store::open(&dir.0).unwrap());
        let instance = instances.create(&spec(Side::Client)).unwrap();
        let other = instances.create(&spec(Side::Client)).unwrap();
        fs::create_dir_all(instance.game().join("saves/a")).unwrap();
        fs::create_dir_all(instance.backups_folder().join("a")).unwrap();
        fs::write(instance.backups_folder().join("a/1.tar.zst"), "backup").unwrap();
        let claim = instance.claim(&store).unwrap();
        assert!(matches!(instance.claim(&store), Err(Error::Busy(_))));
        assert_eq!(claim.delete().unwrap(), Vec::<PathBuf>::new());
        assert!(!instance.folder().exists());
        assert!(!instance.backups_folder().exists());
        assert!(matches!(instances.get(instance.id()), Err(Error::Missing(_))));
        assert!(matches!(instance.claim(&store), Err(Error::Missing(_))));
        // Another of the same name stays.
        assert_eq!(instances.list().unwrap().len(), 1);
        assert!(other.spec().is_ok());
    }

    #[test]
    fn a_portable_server_keeps_its_own_files() {
        let dir = dir("delete-portable");
        let (instances, store) = (Instances::open(&dir.0).unwrap(), Store::open(&dir.0).unwrap());
        let folder = dir.0.join("server");
        let files = [("eula.txt", "eula=true\n")];
        let instance = instances.create_in(&folder, &spec(Side::Server), &files).unwrap();
        fs::create_dir_all(folder.join("world")).unwrap();
        fs::create_dir_all(instance.backups_folder()).unwrap();
        let claim = instance.claim(&store).unwrap();
        assert_eq!(claim.delete().unwrap(), Vec::<PathBuf>::new());
        assert!(!folder.join(OURS).exists());
        assert!(folder.join("world").is_dir() && folder.join("eula.txt").is_file());
        assert!(matches!(instances.portable_around(&folder), Ok(None)));
        // It can be made again there.
        instances.create_in(&folder, &spec(Side::Server), &[]).unwrap();
    }
}
