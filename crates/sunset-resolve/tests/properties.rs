// SPDX-License-Identifier: GPL-2.0-or-later
//! Properties that hold for every catalog.

mod common;

use common::*;
use proptest::prelude::*;
use sunset_resolve::*;
use sunset_types::*;

const GAMES: [&str; 4] = ["26.4", "26.3", "26.2", "26.1"];
const MODS: usize = 6;

#[derive(Debug, Clone)]
struct World {
    catalog: Snapshot,
    spec: Spec,
}

fn name(i: usize) -> String {
    format!("m{i}")
}

fn dep(id: String, versions: &str) -> JarDep {
    JarDep { id, versions: versions.parse().unwrap() }
}

/// Per mod: which games each of two versions supports, what it requires, its
/// sides, whether its jar needs another mod id, and how the user has it.
fn world() -> impl Strategy<Value = World> {
    let one = (
        (0u8..16, 0u8..16),
        prop::collection::vec(0..MODS, 0..3),
        any::<bool>(),
        prop::option::of((0..MODS, 1u8..3)),
        prop::option::of((any::<bool>(), 0u8..3)),
        any::<bool>(),
        prop::option::of((0..MODS, 0usize..4)),
    );
    let pack = prop::option::of((prop::collection::vec(0..MODS, 0..4), 0u8..16, 0..MODS));
    (prop::collection::vec(one, MODS), pack, 0u8..16).prop_map(|(mods, pack, loaders)| {
        let mut catalog = catalog(&GAMES);
        for (i, game) in GAMES.iter().enumerate() {
            if loaders & (1 << i) == 0 && i != GAMES.len() - 1 {
                no_fabric(&mut catalog, game);
            }
        }
        let games = |mask: u8| -> Vec<&str> {
            (0..GAMES.len()).filter(|i| mask & (1 << i) != 0).map(|i| GAMES[i]).collect()
        };
        let mut spec = release(&[]);
        let alias: Vec<bool> = mods.iter().map(|m| m.5).collect();
        // Two keys can turn out to be the same mod.
        let id = |i: usize| if alias[i] && i % 2 == 1 { name(i - 1) } else { name(i) };
        for (i, (masks, requires, client, jar_dep, user, _, breaks)) in mods.into_iter().enumerate()
        {
            let requires: Vec<String> =
                requires.into_iter().filter(|r| *r != i).map(name).collect();
            let requires: Vec<&str> = requires.iter().map(String::as_str).collect();
            let sides = if client { CLIENT } else { BOTH };
            let (a, b) = (games(masks.0), games(masks.1));
            add_with(&mut catalog, &name(i), &[&a, &b], &requires, sides);
            let versions = catalog.mods.get_mut(&key(&name(i))).unwrap();
            for (n, v) in versions.iter_mut().enumerate() {
                let Jar::Read(meta) = &mut v.jar else { unreachable!() };
                meta.id = id(i);
                meta.depends = requires
                    .iter()
                    .map(|r| id(r[1..].parse().unwrap()))
                    .filter(|r| *r != id(i))
                    .map(|r| dep(r, "*"))
                    .collect();
                if let Some((other, p)) = breaks
                    && id(other) != id(i)
                {
                    meta.breaks.push(dep(id(other), ["1.0", "2.0", "<2", "*"][p]));
                }
                if let Some((other, at_least)) = jar_dep
                    && n == 1
                    && id(other) != id(i)
                {
                    meta.depends.push(dep(id(other), &format!(">={at_least}")));
                }
            }
            if let Some((enabled, droppable)) = user {
                spec.mods.push(ModSpec {
                    enabled,
                    droppable: [Droppable::Auto, Droppable::Yes, Droppable::No][droppable as usize],
                    ..ModSpec::new(key(&name(i)))
                });
            }
        }
        if let Some((members, mask, off)) = pack {
            let mut members = members;
            members.sort_unstable();
            members.dedup();
            let mods = members
                .iter()
                .map(|&i| PackMod {
                    key: key(&name(i)),
                    version: catalog.mods[&key(&name(i))][0].clone(),
                })
                .collect();
            let mut p = pack_version(&games(mask));
            p.contents = Some(PackContents { mods, ..p.contents.unwrap() });
            catalog.packs.insert(key("pack"), vec![p]);
            spec.pack =
                Some(PackSpec { disabled: vec![name(off)], ..pack_spec(PackPolicy::LATEST) });
        }
        World { catalog, spec }
    })
}

fn pack_version(games: &[&str]) -> PackVersion {
    common::pack("p1", "1.0", 1, games, &[])
}

/// The catalog as it was when only the oldest `n` game versions existed.
fn at(catalog: &Snapshot, n: usize) -> Snapshot {
    let mut c = catalog.clone();
    c.games.drain(..GAMES.len() - n);
    c
}

/// Checks one lock against the catalog it was resolved from.
fn check(w: &World, lock: &Lock) -> Result<(), TestCaseError> {
    let find = |m: &LockedMod| -> ModVersion {
        let id = m.version_id.as_ref().expect("an active mod has a version");
        let pack = w.catalog.packs.values().flatten().filter_map(|p| p.contents.as_ref());
        let in_pack = pack.flat_map(|c| &c.mods).map(|m| &m.version);
        let all = w.catalog.mods.values().flatten().chain(in_pack);
        all.into_iter().find(|v| v.id == *id).expect("it is in the catalog").clone()
    };
    let active: Vec<(&LockedMod, ModVersion)> =
        lock.mods.iter().filter(|m| m.status == Status::Active).map(|m| (m, find(m))).collect();
    let mut ids: Vec<&str> =
        active.iter().map(|(_, v)| v.jar.meta().unwrap().id.as_str()).collect();
    ids.sort_unstable();
    let count = ids.len();
    ids.dedup();
    prop_assert_eq!(ids.len(), count, "the same mod is active twice");

    for (m, v) in &active {
        for dep in &v.jar.meta().unwrap().depends {
            let met = active.iter().any(|(_, o)| {
                let jar = o.jar.meta().unwrap();
                jar.id == dep.id && dep.versions.matches(&jar.version)
            });
            prop_assert!(met, "{} is active without {}", m.key, dep.id);
        }
        for dep in &v.jar.meta().unwrap().breaks {
            let broken =
                active.iter().any(|(_, o)| o.jar.meta().unwrap().satisfies(dep, Side::Client));
            prop_assert!(!broken, "{} is active with {}", m.key, dep.id);
        }
        prop_assert!(m.group == Group::Pack || v.game_versions.contains(&lock.game.version));
        prop_assert!(lock.loader.is_some());
    }
    for m in lock.mods.iter().filter(|m| m.status == Status::Suspended) {
        let of_spec = w.spec.mods.iter().any(|s| s.key == m.key) && m.group == Group::User;
        prop_assert!(!of_spec || m.droppable, "{} is suspended but required", m.key);
    }
    for s in &w.spec.mods {
        let locked = in_group(
            lock,
            Group::User,
            match &s.key {
                ModKey::Modrinth(id) => id,
                _ => unreachable!(),
            },
        );
        let locked = locked.expect("every mod of the user's is in the lock");
        prop_assert!(s.enabled || locked.status == Status::Disabled);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, failure_persistence: None, ..Default::default() })]

    /// Follows an instance through every game release.
    #[test]
    fn through_every_release(w in world()) {
        let mut lock: Option<Lock> = None;
        for n in 1..=GAMES.len() {
            let c = at(&w.catalog, n);
            match resolve(&w.spec, lock.as_ref(), &c) {
                Plan::Change(change) => {
                    check(&w, &change.lock)?;
                    let index = |l: &Lock| GAMES.iter().position(|g| *g == l.game.version.as_str());
                    if let Some(old) = &lock {
                        prop_assert!(index(&change.lock) <= index(old), "went back");
                        prop_assert_eq!(change.diff.game.is_some(), index(&change.lock) != index(old));
                    }
                    let again = resolve(&w.spec, Some(&change.lock), &c);
                    prop_assert!(matches!(again, Plan::UpToDate { .. }), "not stable: {:#?}", again);
                    lock = Some(change.lock);
                }
                Plan::UpToDate { .. } => prop_assert!(lock.is_some()),
                Plan::Blocked(why) => prop_assert!(!why.is_empty()),
                Plan::NeedsFiles(_) => prop_assert!(false, "every jar is read"),
            }
        }
    }

    /// Reading jars pass by pass ends, and ends where knowing them all does.
    #[test]
    fn two_passes_agree_with_one(w in world()) {
        let mut c = w.catalog.clone();
        for v in c.mods.values_mut().flatten() {
            v.jar = Jar::Unread;
        }
        for p in c.packs.values_mut().flatten() {
            for m in &mut p.contents.as_mut().unwrap().mods {
                m.version.jar = Jar::Unread;
            }
        }
        for _ in 0..100 {
            let Plan::NeedsFiles(files) = resolve(&w.spec, None, &c) else { break };
            prop_assert!(!files.is_empty());
            for f in files {
                let read = w.catalog.mods[&f.key].iter().find(|v| v.id == f.version).unwrap();
                for v in c.mods.get_mut(&f.key).unwrap().iter_mut().filter(|v| v.id == f.version) {
                    v.jar = read.jar.clone();
                }
                for m in c.packs.values_mut().flatten().flat_map(|p| &mut p.contents.as_mut().unwrap().mods) {
                    if m.key == f.key && m.version.id == f.version {
                        m.version.jar = read.jar.clone();
                    }
                }
            }
        }
        match resolve(&w.spec, None, &c) {
            Plan::NeedsFiles(_) => prop_assert!(false, "never stops asking"),
            Plan::Change(change) => check(&w, &change.lock)?,
            Plan::UpToDate { .. } => prop_assert!(false, "there was no lock"),
            Plan::Blocked(_) => {}
        }
    }

    /// If any choice of versions lets every mod run, nothing is suspended.
    /// Checked against trying all of them.
    #[test]
    fn no_mod_is_suspended_needlessly(
        rules in prop::collection::vec((0usize..4, 0usize..3, any::<bool>(), 0usize..4, 0usize..5), 0..12)
    ) {
        const RANGES: [&str; 5] = ["<=1", ">=2", "2.0", ">=3", "1.0 || 3.0"];
        let mut c = catalog(&["26.1"]);
        for m in 0..4 {
            add(&mut c, &name(m), &[&["26.1"], &["26.1"], &["26.1"]], &[]);
        }
        for (m, v, breaks, other, range) in rules {
            if m != other {
                let Jar::Read(meta) = &mut c.mods.get_mut(&key(&name(m))).unwrap()[v].jar else {
                    unreachable!()
                };
                let list = if breaks { &mut meta.breaks } else { &mut meta.depends };
                list.push(dep(name(other), RANGES[range]));
            }
        }
        let jars = |n: usize| -> Vec<JarMeta> {
            (0..4u32)
                .map(|m| c.mods[&key(&name(m as usize))][n / 3usize.pow(m) % 3].jar.meta().unwrap().clone())
                .collect()
        };
        let works = |n: usize| {
            let jars = jars(n);
            jars.iter().all(|jar| {
                jar.depends.iter().all(|d| jars.iter().any(|o| o.satisfies(d, Side::Client)))
                    && jar.breaks.iter().all(|d| !jars.iter().any(|o| o.satisfies(d, Side::Client)))
            })
        };
        let possible = (0..81).any(works);
        let spec = release(&["m0", "m1", "m2", "m3"]);
        let Plan::Change(change) = resolve(&spec, None, &c) else { panic!() };
        let all_run = change.lock.mods.iter().all(|m| m.status == Status::Active);
        prop_assert_eq!(all_run, possible);
        let again = resolve(&spec, Some(&change.lock), &c);
        prop_assert!(matches!(again, Plan::UpToDate { .. }), "not stable: {:#?}", again);
    }
}
