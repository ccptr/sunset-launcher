// SPDX-License-Identifier: GPL-2.0-or-later
//! How one lock differs from another: what an update, or a rollback, changes.

use sunset_types::*;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    /// Present when the game version changes, so worlds need a backup. `from`
    /// is absent for a new instance.
    pub game: Option<(Option<GameVersionId>, GameVersionId)>,
    /// Present when the loader, or its version, changes.
    pub loader: Option<(Option<LockedLoader>, Option<LockedLoader>)>,
    pub pack: Vec<ContentChange>,
    pub mods: Vec<ModChange>,
    pub resource_packs: Vec<ContentChange>,
    pub shader_packs: Vec<ContentChange>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModChange {
    pub key: ModKey,
    /// Its mod id, or else its file's name.
    pub name: String,
    pub group: Group,
    /// The number of the version it has, or had if it was removed.
    pub version: Option<String>,
    pub kind: ChangeKind,
}

/// A change to the pack, or to a resource or shader pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentChange {
    pub key: ModKey,
    /// Its file's name, if it has one.
    pub name: String,
    /// The number of the version it has, or had if it was removed.
    pub version: Option<String>,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    /// To another version. Their numbers, as the platform gives them, if known.
    Updated {
        from: Option<String>,
        to: Option<String>,
    },
    Suspended(Reason),
    Restored,
    Shadowed(ShadowedBy),
    Disabled,
    /// It doesn't run on the instance's side, so it isn't installed.
    OtherSide,
}

impl Diff {
    /// What changes going from `old` to `new`.
    pub fn new(old: Option<&Lock>, new: &Lock) -> Self {
        let from = old.map(|l| l.game.version.clone());
        let game =
            (from.as_ref() != Some(&new.game.version)).then(|| (from, new.game.version.clone()));
        let old_loader = old.and_then(|l| l.loader.clone());
        let loader = (old_loader != new.loader).then(|| (old_loader, new.loader.clone()));
        let old_pack = old.and_then(|l| l.pack.as_ref()).map(Pack);
        let pack: Vec<Pack> = old_pack.into_iter().collect();
        let new_pack: Vec<Pack> = new.pack.as_ref().map(Pack).into_iter().collect();
        let empty = Lock::new(new.game.clone());
        let old = old.unwrap_or(&empty);
        Self {
            game,
            loader,
            pack: content(&pack, &new_pack),
            mods: changes(&old.mods, &new.mods)
                .into_iter()
                .map(|(m, kind)| ModChange {
                    key: m.key.clone(),
                    name: m.name(),
                    group: m.group,
                    version: m.version().1.cloned(),
                    kind,
                })
                .collect(),
            resource_packs: content(&old.resource_packs, &new.resource_packs),
            shader_packs: content(&old.shader_packs, &new.shader_packs),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn content<T: Item>(old: &[T], new: &[T]) -> Vec<ContentChange> {
    changes(old, new)
        .into_iter()
        .map(|(c, kind)| ContentChange {
            key: c.key().clone(),
            name: c.name(),
            version: c.version().1.cloned(),
            kind,
        })
        .collect()
}

/// What is in a lock's lists, as far as telling changes goes.
trait Item {
    fn key(&self) -> &ModKey;
    /// Whether both are the same thing, in whatever version.
    fn same(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
    fn name(&self) -> String;
    fn status(&self) -> Status;
    fn version(&self) -> (Option<&VersionId>, Option<&String>);
    fn reason(&self) -> Option<Reason>;
    fn shadowed_by(&self) -> Option<&ShadowedBy> {
        None
    }
}

/// Each that was added, removed, or changed version or status.
fn changes<'a, T: Item>(old: &'a [T], new: &'a [T]) -> Vec<(&'a T, ChangeKind)> {
    let mut changes = Vec::new();
    for m in new {
        let was = old.iter().find(|o| o.same(m));
        let was_status = was.map(|w| w.status());
        let kind = match m.status() {
            Status::Active => match was {
                None => Some(ChangeKind::Added),
                Some(w) if w.status() != Status::Active => Some(ChangeKind::Restored),
                Some(w) => match (w.version(), m.version()) {
                    ((Some(from), from_number), (Some(to), to_number)) if from != to => {
                        Some(ChangeKind::Updated {
                            from: from_number.cloned(),
                            to: to_number.cloned(),
                        })
                    }
                    _ => None,
                },
            },
            Status::Suspended if was_status != Some(Status::Suspended) => {
                m.reason().map(ChangeKind::Suspended)
            }
            Status::Shadowed if was_status != Some(Status::Shadowed) => {
                m.shadowed_by().cloned().map(ChangeKind::Shadowed)
            }
            Status::Disabled if was_status != Some(Status::Disabled) => Some(ChangeKind::Disabled),
            Status::OtherSide if was_status != Some(Status::OtherSide) => {
                Some(ChangeKind::OtherSide)
            }
            Status::Suspended | Status::Shadowed | Status::Disabled | Status::OtherSide => None,
        };
        changes.extend(kind.map(|kind| (m, kind)));
    }
    for o in old.iter().filter(|o| !new.iter().any(|m| o.same(m))) {
        changes.push((o, ChangeKind::Removed));
    }
    changes
}

impl Item for LockedMod {
    fn key(&self) -> &ModKey {
        &self.key
    }

    fn same(&self, other: &Self) -> bool {
        self.key == other.key && self.group == other.group
    }

    fn name(&self) -> String {
        let file = || self.file_name.as_ref().map(|f| f.to_string());
        self.mod_id.clone().or_else(file).unwrap_or_else(|| self.key.to_string())
    }

    fn status(&self) -> Status {
        self.status
    }

    fn version(&self) -> (Option<&VersionId>, Option<&String>) {
        (self.version_id.as_ref(), self.version_number.as_ref())
    }

    fn reason(&self) -> Option<Reason> {
        self.reason.clone()
    }

    fn shadowed_by(&self) -> Option<&ShadowedBy> {
        self.shadowed_by.as_ref()
    }
}

impl Item for LockedContent {
    fn key(&self) -> &ModKey {
        &self.key
    }

    fn name(&self) -> String {
        let file = self.file_name.as_ref().map(|f| f.to_string());
        file.unwrap_or_else(|| self.key.to_string())
    }

    fn status(&self) -> Status {
        self.status
    }

    fn version(&self) -> (Option<&VersionId>, Option<&String>) {
        (self.version_id.as_ref(), self.version_number.as_ref())
    }

    fn reason(&self) -> Option<Reason> {
        self.reason.clone()
    }
}

/// The pack, which is suspended or not.
struct Pack<'a>(&'a LockedPack);

impl Item for Pack<'_> {
    fn key(&self) -> &ModKey {
        &self.0.key
    }

    fn name(&self) -> String {
        self.0.key.to_string()
    }

    fn status(&self) -> Status {
        match self.0.status {
            PackStatus::Active => Status::Active,
            PackStatus::Suspended => Status::Suspended,
        }
    }

    fn version(&self) -> (Option<&VersionId>, Option<&String>) {
        (Some(&self.0.version_id), Some(&self.0.version_number))
    }

    fn reason(&self) -> Option<Reason> {
        Some(Reason::PackSuspended)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(id: &str, version: &str, status: Status) -> LockedContent {
        LockedContent {
            key: ModKey::Modrinth(id.into()),
            version_id: Some(version.into()),
            version_number: Some(format!("v{version}")),
            file: None,
            file_name: Some(format!("{id}-{version}.zip").parse().unwrap()),
            status,
            reason: (status == Status::Suspended).then(|| Reason::NoVersionFor("26.2".into())),
        }
    }

    fn lock(game: &str, packs: Vec<LockedContent>) -> Lock {
        let game = LockedGame { version: game.into(), data_version: None, held: false };
        Lock { shader_packs: packs, ..Lock::new(game) }
    }

    #[test]
    fn packs_are_told_apart_like_mods() {
        let old = lock(
            "26.1",
            vec![
                content("kept", "1", Status::Active),
                content("newer", "1", Status::Active),
                content("gone", "1", Status::Active),
                content("off", "1", Status::Active),
            ],
        );
        let new = lock(
            "26.2",
            vec![
                content("kept", "1", Status::Active),
                content("newer", "2", Status::Active),
                content("off", "1", Status::Suspended),
                content("added", "1", Status::Active),
            ],
        );
        let diff = Diff::new(Some(&old), &new);
        assert_eq!(diff.game, Some((Some("26.1".into()), "26.2".into())));
        assert_eq!(diff.loader, None);
        let kinds: Vec<(&str, &ChangeKind)> =
            diff.shader_packs.iter().map(|c| (c.name.as_str(), &c.kind)).collect();
        let to = |from: &str, to: &str| ChangeKind::Updated {
            from: Some(from.into()),
            to: Some(to.into()),
        };
        assert_eq!(
            kinds,
            [
                ("newer-2.zip", &to("v1", "v2")),
                ("off-1.zip", &ChangeKind::Suspended(Reason::NoVersionFor("26.2".into()))),
                ("added-1.zip", &ChangeKind::Added),
                ("gone-1.zip", &ChangeKind::Removed),
            ]
        );
        assert!(diff.mods.is_empty() && diff.resource_packs.is_empty() && diff.pack.is_empty());
    }

    #[test]
    fn a_new_instance_is_all_added() {
        let new = lock("26.1", vec![content("a", "1", Status::Active)]);
        let diff = Diff::new(None, &new);
        assert_eq!(diff.game, Some((None, "26.1".into())));
        assert_eq!(diff.shader_packs[0].kind, ChangeKind::Added);
        assert!(Diff::new(Some(&new), &new).is_empty());
    }
}
