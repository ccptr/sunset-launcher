// SPDX-License-Identifier: GPL-2.0-or-later
//! Resolving an instance at one game version.

use std::collections::{BTreeMap, BTreeSet};

use sunset_types::*;

use crate::pick::{self, PackChoice};
use crate::search::{self, Solved};
use crate::{Candidate, Catalog, NeededFile, NeededKind, Why};

pub(crate) enum Outcome {
    Done(Box<Lock>),
    NeedsFiles(Vec<NeededFile>),
    Blocked(Vec<Why>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Pack,
    /// The user's `[[mod]]`.
    Spec,
    /// Added because something requires it.
    Dependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    Active,
    Suspended(Reason),
    /// By the entry with this index.
    Shadowed(usize),
    Disabled,
    /// The version it would run is for the other side.
    OtherSide,
}

pub(crate) type Id = (Group, ModKey);
/// How far down its candidates a mod's version is; absent means the first.
pub(crate) type Ranks = BTreeMap<ModKey, usize>;
/// Mods suspended to settle a conflict.
pub(crate) type Forced = BTreeMap<Id, Reason>;

#[derive(Debug, Clone)]
pub(crate) struct Entry<'a> {
    pub key: ModKey,
    group: Group,
    pub origin: Origin,
    policy: VersionPolicy,
    pinned: Option<&'a VersionId>,
    /// What would run at this game version.
    pub version: Option<&'a ModVersion>,
    /// What the lock has for it in the same group.
    locked: Option<&'a LockedMod>,
    droppable: Droppable,
    mod_id: Option<String>,
    state: State,
    /// The instance's.
    pub side: Side,
}

impl<'a> Entry<'a> {
    pub fn id(&self) -> Id {
        (self.group, self.key.clone())
    }

    pub fn jar(&self) -> Option<&'a JarMeta> {
        self.version?.jar.meta()
    }

    pub fn active(&self) -> bool {
        self.state == State::Active
    }

    pub fn has_id(&self, id: &str) -> bool {
        self.mod_id.as_deref() == Some(id)
            || self.jar().is_some_and(|jar| jar.provided(self.side).any(|(own, _)| own == id))
    }

    pub fn provides(&self, dep: &JarDep) -> bool {
        self.jar().is_some_and(|jar| jar.satisfies(dep, self.side))
    }
}

/// Whether a version runs on a side, by its jar and its platform. Either one
/// saying it doesn't is enough.
pub(crate) fn runs_on(v: &ModVersion, side: Side) -> bool {
    v.jar.meta().is_none_or(|jar| jar.environment.runs_on(side))
        && v.sides.on(side) != Support::Unsupported
}

/// Ids in `depends` that aren't mods. `pick` has checked the first two.
fn is_builtin(id: &str) -> bool {
    matches!(id, "minecraft" | "fabricloader" | "java")
}

/// The mods of an instance at one game version, with one choice of versions.
pub(crate) struct Attempt<'a> {
    catalog: &'a dyn Catalog,
    game: &'a GameVersion,
    side: Side,
    loader: Option<(Loader, &'a LoaderVersion)>,
    /// The instance has no loader, as the user chose.
    vanilla: bool,
    lock: Option<&'a Lock>,
    /// The pack's and the user's mods, before anything is decided.
    base: Vec<Entry<'a>>,
    pub ranks: Ranks,
    forced: Forced,
    pub entries: Vec<Entry<'a>>,
}

pub(crate) fn attempt<'a>(
    spec: &'a Spec,
    lock: Option<&'a Lock>,
    catalog: &'a dyn Catalog,
    candidate: &Candidate<'a>,
) -> Outcome {
    let game = candidate.game;
    let pack_loader = match candidate.pack {
        PackChoice::Version(v) => pick::named_loader(v),
        _ => None,
    };
    let loader = spec.loader.as_ref().and_then(|l| {
        let oldest = pack_loader.filter(|p| p.kind == l.kind).map(|p| p.version.as_str());
        Some((l.kind, pick::loader(l, catalog, game, oldest)?))
    });
    let mut this = Attempt {
        catalog,
        game,
        side: spec.game.side,
        loader,
        vanilla: spec.loader.is_none(),
        lock,
        base: Vec::new(),
        ranks: Ranks::new(),
        forced: Forced::new(),
        entries: Vec::new(),
    };

    let mut needed = Vec::new();
    let mut new = Lock::new(LockedGame {
        version: game.id.clone(),
        data_version: game.data_version.or_else(|| {
            lock.filter(|l| l.game.version == game.id).and_then(|l| l.game.data_version)
        }),
        held: false,
    });
    new.loader = loader.map(|(kind, l)| LockedLoader { kind, version: l.version.clone() });

    // The pack, whole.
    let mut carried: Vec<LockedMod> = Vec::new();
    if let Some(pack) = &spec.pack {
        let locked = pick::locked_pack(pack, lock);
        match usable_pack(candidate.pack, loader.is_some(), &pack.key) {
            Ok(version) => {
                match &version.contents {
                    Some(contents) => this.add_pack(pack, locked.is_some(), contents),
                    None => needed.push(NeededFile {
                        kind: NeededKind::Pack,
                        key: pack.key.clone(),
                        version: version.id.clone(),
                        manual: version.manual_download,
                    }),
                }
                new.pack = Some(LockedPack {
                    key: pack.key.clone(),
                    version_id: version.id.clone(),
                    version_number: version.number.clone(),
                    status: PackStatus::Active,
                    files: version.contents.as_ref().map_or_else(Vec::new, |c| {
                        // Optional ones the user turned off are left out.
                        let on = |f: &&PackFile| !pack.disabled.contains(&f.path.to_string());
                        c.files.iter().filter(on).cloned().collect()
                    }),
                });
            }
            Err(why) => {
                let mods: Vec<&LockedMod> = match locked {
                    Some(_) => lock.map_or(&[][..], |l| &l.mods).iter(),
                    None => [].iter(),
                }
                .filter(|m| m.group == Group::Pack)
                .collect();
                let droppable = match pack.droppable {
                    Droppable::Yes => true,
                    Droppable::No => false,
                    // Nothing is known about a pack that was never installed.
                    Droppable::Auto => !mods.is_empty() && mods.iter().all(|m| m.droppable),
                };
                if !droppable {
                    return Outcome::Blocked(vec![why]);
                }
                new.pack =
                    locked.map(|l| LockedPack { status: PackStatus::Suspended, ..l.clone() });
                carried = mods
                    .into_iter()
                    .map(|m| LockedMod {
                        status: Status::Suspended,
                        reason: Some(Reason::PackSuspended),
                        shadowed_by: None,
                        ..m.clone()
                    })
                    .collect();
            }
        }
    }

    for m in &spec.mods {
        this.add_spec(m);
    }
    let mut root = this.rebuild(Ranks::new(), Forced::new());
    needed.extend(root.unread());
    if !needed.is_empty() {
        // Don't download anything for a game version that no file can unblock.
        // Another platform's jar could still turn out to be the same mod.
        let pack_active = new.pack.as_ref().is_some_and(|p| p.status == PackStatus::Active);
        let hopeless = root.blockers().into_iter().filter(|why| match why {
            Why::Mod { key, .. } => needed.iter().all(|n| n.key.source() == key.source()),
            _ => false,
        });
        let hopeless: Vec<Why> = if pack_active { Vec::new() } else { hopeless.collect() };
        return match hopeless.is_empty() {
            true => Outcome::NeedsFiles(needed),
            false => Outcome::Blocked(hopeless),
        };
    }
    root.suspend_missing();
    let blockers = root.blockers();
    if !blockers.is_empty() {
        return Outcome::Blocked(blockers);
    }
    let this = match search::solve(&root) {
        Solved::Done(attempt) => attempt,
        Solved::NeedsFiles(files) => return Outcome::NeedsFiles(files),
        Solved::Blocked(whys) => return Outcome::Blocked(whys),
    };
    new.mods = this.locked_mods();
    new.mods.extend(carried);
    let was = |list: fn(&Lock) -> &Vec<LockedContent>| lock.map_or(&[][..], |l| list(l));
    new.resource_packs = this.content(&spec.resource_packs, was(|l| &l.resource_packs));
    new.shader_packs = this.content(&spec.shader_packs, was(|l| &l.shader_packs));
    Outcome::Done(Box::new(new))
}

fn usable_pack<'a>(
    choice: PackChoice<'a>,
    has_loader: bool,
    key: &ModKey,
) -> Result<&'a PackVersion, Why> {
    match choice {
        PackChoice::Version(v) if !pick::needs_loader(v) || has_loader => Ok(v),
        PackChoice::Version(_) => Err(Why::PackHasNoLoader(key.clone())),
        other => Err(other.why(key)),
    }
}

impl<'a> Attempt<'a> {
    fn locked(&self, group: Group, key: &ModKey) -> Option<&'a LockedMod> {
        self.lock?.mods.iter().find(|m| m.group == group && m.key == *key)
    }

    /// A key's versions: the platform's, and the one the pack has. A jar no
    /// platform knows only has the pack's.
    fn all_versions(&self, key: &ModKey) -> impl Iterator<Item = &'a ModVersion> {
        let packs = self.base.iter().filter(|e| e.origin == Origin::Pack && e.key == *key);
        self.catalog.mod_versions(key).iter().chain(packs.filter_map(|e| e.version))
    }

    /// The mod id of a key, from whichever of its jars has been read.
    fn known_mod_id(&self, key: &ModKey, version: Option<&ModVersion>) -> Option<String> {
        version
            .into_iter()
            .chain(self.all_versions(key))
            .find_map(|v| Some(v.jar.meta()?.id.clone()))
            .or_else(|| self.lock?.mods.iter().find(|m| m.key == *key)?.mod_id.clone())
    }

    fn add_pack(&mut self, pack: &PackSpec, same_pack: bool, contents: &'a PackContents) {
        for m in &contents.mods {
            let mod_id = self.known_mod_id(&m.key, Some(&m.version));
            let key = m.key.to_string();
            let off = pack.disabled.iter().any(|d| *d == key || Some(d) == mod_id.as_ref());
            let locked = self.locked(Group::Pack, &m.key).filter(|_| same_pack);
            self.base.push(Entry {
                key: m.key.clone(),
                group: Group::Pack,
                origin: Origin::Pack,
                policy: VersionPolicy::Exact,
                pinned: Some(&m.version.id),
                version: Some(&m.version),
                locked,
                droppable: Droppable::Auto,
                mod_id,
                state: match off {
                    true => State::Disabled,
                    false if !runs_on(&m.version, self.side) => State::OtherSide,
                    false => State::Active,
                },
                side: self.side,
            });
        }
    }

    fn add_spec(&mut self, m: &'a ModSpec) {
        let locked = self.locked(Group::User, &m.key);
        self.base.push(Entry {
            key: m.key.clone(),
            group: Group::User,
            origin: Origin::Spec,
            policy: m.policy.clone(),
            pinned: m.version.as_ref().or(locked.and_then(|l| l.version_id.as_ref())),
            version: None,
            locked,
            droppable: m.droppable,
            mod_id: None,
            state: if m.enabled { State::Active } else { State::Disabled },
            side: self.side,
        });
    }

    /// The versions an entry could run, best first.
    pub fn candidates(&self, e: &Entry) -> Vec<&'a ModVersion> {
        let Some(loader) = self.loader else { return Vec::new() };
        pick::mod_versions(self.catalog, &e.key, &e.policy, e.pinned, self.game, loader)
    }

    /// Gives an entry the version at its rank.
    fn choose(&self, e: &mut Entry<'a>) {
        let rank = self.ranks.get(&e.key).copied().unwrap_or(0);
        e.version = self.candidates(e).get(rank).copied();
        e.mod_id = self.known_mod_id(&e.key, e.version);
        if e.state != State::Active {
            return;
        }
        match e.version {
            Some(v) if !runs_on(v, self.side) => e.state = State::OtherSide,
            Some(_) => {}
            None => {
                let game = self.game.id.clone();
                e.state = State::Suspended(match self.loader {
                    None if self.vanilla => Reason::NoLoader,
                    None => Reason::NoLoaderFor(game),
                    Some(_) => Reason::NoVersionFor(game),
                });
            }
        }
    }

    /// The same mods with other choices.
    pub fn rebuild(&self, ranks: Ranks, forced: Forced) -> Self {
        let mut new =
            Attempt { base: self.base.clone(), entries: self.base.clone(), ranks, forced, ..*self };
        for i in 0..new.entries.len() {
            if new.entries[i].origin != Origin::Pack {
                let mut e = new.entries[i].clone();
                new.choose(&mut e);
                new.entries[i] = e;
            }
        }
        new.add_dependencies();
        new.shadow_duplicates();
        for e in new.entries.iter_mut().filter(|e| e.state == State::Active) {
            if let Some(reason) = new.forced.get(&(e.group, e.key.clone())) {
                e.state = State::Suspended(reason.clone());
            }
        }
        new
    }

    /// The jars to read before anything can be decided. What the user selected
    /// comes first: only then is it known what that really depends on.
    pub fn unread(&self) -> Vec<NeededFile> {
        let unread = |e: &&Entry| e.active() && e.version.is_some_and(|v| v.jar == Jar::Unread);
        self.entries
            .iter()
            .filter(unread)
            .filter_map(|e| {
                let v = e.version?;
                let (key, version) = (e.key.clone(), v.id.clone());
                Some(NeededFile { kind: NeededKind::Mod, key, version, manual: v.manual_download })
            })
            .collect()
    }

    /// The pack's and the user's mods that won't run though they should.
    pub fn lost(&self) -> BTreeSet<Id> {
        let lost = |e: &&Entry| match &e.state {
            State::Suspended(_) => true,
            State::Shadowed(by) => matches!(self.entries[*by].state, State::Suspended(_)),
            State::Active | State::Disabled | State::OtherSide => false,
        };
        let added = self.entries.iter().filter(|e| e.origin != Origin::Dependency);
        added.filter(lost).map(Entry::id).collect()
    }

    /// The mod ids a key is known to have, from whichever of its jars have been
    /// read.
    fn known_ids(&self, key: &ModKey) -> BTreeSet<&str> {
        let jars = self.all_versions(key).filter_map(|v| v.jar.meta());
        let locked = self.lock.map_or(&[][..], |l| &l.mods).iter().filter(|m| m.key == *key);
        jars.flat_map(|jar| jar.provided(self.side).map(|(id, _)| id))
            .chain(locked.filter_map(|m| m.mod_id.as_deref()))
            .collect()
    }

    /// What to add for an entry: the platform's list, cut down to what can
    /// provide something the jar depends on and nothing has yet. A jar that
    /// hasn't been read asks for nothing; its metadata is better than the
    /// platform's and comes first.
    fn wanted(&self, e: &Entry<'a>) -> Vec<&'a ModKey> {
        let Some(version) = e.version.filter(|_| e.active() && !self.forced.contains_key(&e.id()))
        else {
            return Vec::new();
        };
        let present = |id: &str| {
            self.entries
                .iter()
                .any(|e| matches!(e.state, State::Active | State::Disabled) && e.has_id(id))
        };
        let missing: Option<Vec<&str>> = match &version.jar {
            Jar::Unread => return Vec::new(),
            Jar::NoMetadata => None,
            Jar::Read(jar) => Some(
                jar.depends
                    .iter()
                    .map(|dep| dep.id.as_str())
                    .filter(|id| !is_builtin(id) && !present(id))
                    .collect(),
            ),
        };
        let helps = |key: &&ModKey| {
            let ids = self.known_ids(key);
            match &missing {
                Some(missing) if ids.is_empty() => !missing.is_empty(),
                Some(missing) => missing.iter().any(|id| ids.contains(id)),
                None => !ids.iter().any(|id| present(id)),
            }
        };
        version.requires.iter().filter(helps).collect()
    }

    /// Adds what active entries depend on and nothing provides yet, in the
    /// group of the first that needs it.
    fn add_dependencies(&mut self) {
        let mut i = 0;
        while i < self.entries.len() {
            let group = self.entries[i].group;
            for key in self.wanted(&self.entries[i]) {
                if self.entries.iter().any(|e| e.key == *key) {
                    continue;
                }
                let mut entry = Entry {
                    key: key.clone(),
                    group,
                    origin: Origin::Dependency,
                    policy: VersionPolicy::Latest,
                    pinned: None,
                    version: None,
                    locked: self.locked(group, key),
                    droppable: Droppable::Auto,
                    mod_id: None,
                    state: State::Active,
                    side: self.side,
                };
                self.choose(&mut entry);
                self.entries.push(entry);
            }
            i += 1;
        }
    }

    /// Leaves one entry per mod. The pack's wins even when the user disabled
    /// it, since enabling it again is how they get it back.
    fn shadow_duplicates(&mut self) {
        let rank = |e: &Entry| match (e.origin, &e.state) {
            (Origin::Pack, State::Active | State::Disabled) => Some(0),
            (Origin::Spec, State::Active) => Some(1),
            (Origin::Spec, State::Disabled) => Some(2),
            (Origin::Dependency, State::Active) => Some(3),
            _ => None,
        };
        let same =
            |a: &Entry, b: &Entry| a.key == b.key || (a.mod_id.is_some() && a.mod_id == b.mod_id);
        let winners: Vec<Option<usize>> = self
            .entries
            .iter()
            .map(|e| {
                (0..self.entries.len())
                    .filter(|&j| same(e, &self.entries[j]))
                    .filter_map(|j| Some((rank(&self.entries[j])?, j)))
                    .min()
                    .map(|(_, j)| j)
            })
            .collect();
        for (i, winner) in winners.into_iter().enumerate() {
            let entry = &mut self.entries[i];
            if let Some(winner) = winner
                && winner != i
                && entry.state != State::Disabled
            {
                entry.state = State::Shadowed(winner);
            }
        }
    }

    /// Whether something active stands in for `key`.
    fn provided(&self, key: &ModKey) -> bool {
        let stands_in = |e: &Entry| match e.state {
            State::Active => true,
            State::Shadowed(by) => self.entries[by].active(),
            State::Suspended(_) | State::Disabled | State::OtherSide => false,
        };
        if self.entries.iter().any(|e| e.key == *key && stands_in(e)) {
            return true;
        }
        let mod_id = self.known_mod_id(key, None);
        mod_id.is_some() && self.entries.iter().any(|e| e.active() && e.mod_id == mod_id)
    }

    /// What an active entry lacks altogether. A wrong version is a conflict
    /// instead (see `search`).
    fn missing(&self, e: &Entry) -> Option<Reason> {
        let version = e.version?;
        let Some(jar) = version.jar.meta() else {
            let key = version.requires.iter().find(|key| !self.provided(key))?;
            return Some(Reason::Needs(key.clone()));
        };
        let missing = jar.depends.iter().find(|dep| {
            !is_builtin(&dep.id) && !self.entries.iter().any(|p| p.active() && p.has_id(&dep.id))
        })?;
        // Name the project if the platform tells which one it is.
        let project = version.requires.iter().find(|key| {
            let ids = self.known_ids(key);
            ids.contains(missing.id.as_str()) || (ids.is_empty() && !self.provided(key))
        });
        Some(match project {
            Some(key) => Reason::Needs(key.clone()),
            None => Reason::NeedsMod(missing.id.clone()),
        })
    }

    pub fn suspend_missing(&mut self) {
        loop {
            let missing: Vec<(usize, Reason)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.active())
                .filter_map(|(i, e)| Some((i, self.missing(e)?)))
                .collect();
            if missing.is_empty() {
                return;
            }
            for (i, reason) in missing {
                self.entries[i].state = State::Suspended(reason);
            }
        }
    }

    /// Whether `e`, as it would run, depends on `dep`.
    fn depends_on(&self, e: &Entry, dep: &Entry) -> bool {
        let Some(version) = e.version else { return false };
        match version.jar.meta() {
            Some(jar) if jar.depends.iter().any(|d| dep.has_id(&d.id)) => true,
            Some(_) if !self.known_ids(&dep.key).is_empty() => false,
            _ => version.requires.iter().any(|key| {
                *key == dep.key
                    || (dep.mod_id.is_some() && self.known_mod_id(key, None) == dep.mod_id)
            }),
        }
    }

    /// Whether a mod's own metadata says leaving it out is safe.
    fn looks_droppable(v: &ModVersion) -> bool {
        let client_jar = v.jar.meta().is_some_and(|jar| jar.environment == Environment::Client);
        let client_sides = matches!(v.sides.client, Support::Required | Support::Optional)
            && v.sides.server == Support::Unsupported;
        client_jar || client_sides
    }

    /// The decision for one entry, without what it inherits as a dependency.
    /// For something that won't run, what matters is the version that has been
    /// running, since that's the one that touched the worlds.
    fn own_droppable(&self, e: &Entry) -> bool {
        match e.droppable {
            Droppable::Yes => return true,
            Droppable::No => return false,
            Droppable::Auto => {}
        }
        let all = self.catalog.mod_versions(&e.key);
        if !e.active()
            && let Some(locked) = e.locked
            && let Some(id) = &locked.version_id
        {
            return match all.iter().find(|v| v.id == *id) {
                Some(v) => Self::looks_droppable(v),
                None => locked.droppable,
            };
        }
        let newest = || all.iter().max_by_key(|v| v.published);
        e.version.or_else(newest).is_some_and(Self::looks_droppable)
    }

    /// The decision for every entry. A dependency inherits from what needs it.
    fn droppable(&self) -> Vec<bool> {
        let mut result: Vec<bool> = self.entries.iter().map(|e| self.own_droppable(e)).collect();
        loop {
            let inherits = |i: usize| {
                let e = &self.entries[i];
                let mut dependents = (0..self.entries.len())
                    .filter(|&j| {
                        !matches!(self.entries[j].state, State::Disabled | State::OtherSide)
                    })
                    .filter(|&j| j != i && self.depends_on(&self.entries[j], e))
                    .peekable();
                e.origin == Origin::Dependency
                    && dependents.peek().is_some()
                    && dependents.all(|j| result[j])
            };
            let found = (0..result.len()).find(|&i| !result[i] && inherits(i));
            match found {
                Some(i) => result[i] = true,
                None => return result,
            }
        }
    }

    /// Mods that would be missing although they aren't droppable. Dependencies
    /// aren't listed: the mods that need them are. Nor are mods of an instance
    /// that the user made vanilla.
    pub fn blockers(&self) -> Vec<Why> {
        let droppable = self.droppable();
        let lost = |e: &Entry| match &e.state {
            State::Suspended(reason) => Some(reason.clone()),
            State::Shadowed(by) => match &self.entries[*by].state {
                State::Suspended(reason) => Some(reason.clone()),
                _ => None,
            },
            State::Active | State::Disabled | State::OtherSide => None,
        };
        self.entries
            .iter()
            .zip(droppable)
            .filter(|(e, droppable)| !droppable && e.origin != Origin::Dependency)
            .filter_map(|(e, _)| Some(Why::Mod { key: e.key.clone(), reason: lost(e)? }))
            .filter(|why| !matches!(why, Why::Mod { reason: Reason::NoLoader, .. }))
            .collect()
    }

    /// Which entries belong in the lock: everything but dependencies nothing
    /// needs any more. A dependency that couldn't be had stays, as the
    /// explanation for what was suspended over it.
    fn kept(&self) -> Vec<bool> {
        let mut kept: Vec<bool> =
            self.entries.iter().map(|e| e.origin != Origin::Dependency).collect();
        let mut queue: Vec<usize> = (0..kept.len()).filter(|&i| kept[i]).collect();
        while let Some(i) = queue.pop() {
            let e = &self.entries[i];
            for (j, dep) in self.entries.iter().enumerate() {
                let wanted = match (&e.state, &dep.state) {
                    (State::Active, State::Active) => self.depends_on(e, dep),
                    (State::Suspended(Reason::Needs(key)), State::Suspended(_)) => *key == dep.key,
                    _ => false,
                };
                if wanted && !kept[j] {
                    kept[j] = true;
                    queue.push(j);
                }
            }
        }
        kept
    }

    fn locked_mods(&self) -> Vec<LockedMod> {
        let (droppable, kept) = (self.droppable(), self.kept());
        let mut order: Vec<usize> = (0..self.entries.len()).filter(|&i| kept[i]).collect();
        // Dependencies come last, in an order that doesn't depend on who
        // needed them first.
        order.sort_by(|&a, &b| {
            let rank = |i: usize| {
                let e = &self.entries[i];
                (e.origin == Origin::Dependency).then(|| (e.group, e.key.clone()))
            };
            rank(a).cmp(&rank(b))
        });
        order.into_iter().map(|i| self.locked_mod(&self.entries[i], droppable[i])).collect()
    }

    fn locked_mod(&self, e: &Entry, droppable: bool) -> LockedMod {
        let running = e.version.filter(|_| e.active());
        let (version_id, version_number, file, file_name) = match (running, e.locked) {
            (Some(v), _) => {
                (Some(v.id.clone()), Some(v.number.clone()), v.file, v.file_name.clone())
            }
            // The last good version.
            (None, Some(l)) => {
                (l.version_id.clone(), l.version_number.clone(), l.file, l.file_name.clone())
            }
            (None, None) => (None, None, None, None),
        };
        let (status, reason, shadowed_by) = match &e.state {
            State::Active => (Status::Active, None, None),
            State::Disabled => (Status::Disabled, None, None),
            State::OtherSide => (Status::OtherSide, None, None),
            State::Suspended(reason) => (Status::Suspended, Some(reason.clone()), None),
            State::Shadowed(by) => {
                let by = &self.entries[*by];
                let by = match by.group {
                    Group::Pack => ShadowedBy::Pack(PackWord::Pack),
                    Group::User => ShadowedBy::Mod(by.key.clone()),
                };
                (Status::Shadowed, None, Some(by))
            }
        };
        LockedMod {
            key: e.key.clone(),
            mod_id: e.mod_id.clone(),
            group: e.group,
            version_id,
            version_number,
            file,
            file_name,
            droppable,
            status,
            reason,
            shadowed_by,
        }
    }

    fn content(&self, specs: &[ModSpec], was: &[LockedContent]) -> Vec<LockedContent> {
        specs
            .iter()
            .map(|m| {
                let locked = was.iter().find(|l| l.key == m.key);
                let pinned = m.version.as_ref().or(locked.and_then(|l| l.version_id.as_ref()));
                let picked =
                    pick::content_version(self.catalog, &m.key, &m.policy, pinned, self.game)
                        .filter(|_| m.enabled);
                LockedContent {
                    key: m.key.clone(),
                    version_id: match picked {
                        Some(v) => Some(v.id.clone()),
                        None => locked.and_then(|l| l.version_id.clone()),
                    },
                    version_number: match picked {
                        Some(v) => Some(v.number.clone()),
                        None => locked.and_then(|l| l.version_number.clone()),
                    },
                    file: match picked {
                        Some(v) => v.file,
                        None => locked.and_then(|l| l.file),
                    },
                    file_name: match picked {
                        Some(v) => v.file_name.clone(),
                        None => locked.and_then(|l| l.file_name.clone()),
                    },
                    status: match picked {
                        _ if !m.enabled => Status::Disabled,
                        Some(_) => Status::Active,
                        None => Status::Suspended,
                    },
                    reason: (m.enabled && picked.is_none())
                        .then(|| Reason::NoVersionFor(self.game.id.clone())),
                }
            })
            .collect()
    }
}
