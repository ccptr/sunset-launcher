// SPDX-License-Identifier: GPL-2.0-or-later
//! One test per rule in PLAN.md and ARCHITECTURE.md.

mod common;

use common::*;
use sunset_resolve::*;
use sunset_types::*;

const G: &[&str] = &["26.1"];
const GG: &[&str] = &["26.2", "26.1"];

/// The catalog a moment before 26.2 came out.
fn before(c: &Snapshot) -> Snapshot {
    let mut c = c.clone();
    c.games.remove(0);
    c
}

// --- Choosing the game version ---

#[test]
fn installs_the_latest_release() {
    let mut c = catalog(&["26.3-snapshot-1", "26.2", "26.1"]);
    add(&mut c, "sodium", &[&["26.1"], &["26.2"]], &[]);
    let lock = install(&release(&["sodium"]), &c);
    assert_eq!(lock.game.version, "26.2".into());
    assert_eq!(lock.loader.as_ref().unwrap().version, "0.18.1");
    assert_active(&lock, "sodium", "sodium-2");
}

#[test]
fn snapshots_follow_whichever_is_newest() {
    let s = spec(GamePolicy::LatestSnapshot, &[]);
    let newest = |games: &[&str]| install(&s, &catalog(games)).game.version;
    assert_eq!(newest(&["26.2-snapshot-1", "26.1"]), "26.2-snapshot-1".into());
    assert_eq!(newest(&["26.2", "26.2-snapshot-1"]), "26.2".into());
}

#[test]
fn april_fools_only_when_asked() {
    let c = catalog(&["26w14potato-1", "26.1"]);
    let mut s = spec(GamePolicy::LatestSnapshot, &[]);
    assert_eq!(install(&s, &c).game.version, "26.1".into());
    s.game.april_fools = true;
    assert_eq!(install(&s, &c).game.version, "26w14potato-1".into());
}

#[test]
fn exact_stays_put_and_may_go_back() {
    let c = catalog(GG);
    let mut s = spec(GamePolicy::Exact, &[]);
    s.game.version = Some("26.1".into());
    let lock = install(&release(&[]), &c);
    assert_eq!(change(&s, Some(&lock), &c).lock.game.version, "26.1".into());
    s.game.version = Some("27.0".into());
    assert_eq!(summary(&blocked(&s, None, &c))[0].1, "there is no Minecraft version 27.0");
}

#[test]
fn never_goes_below_the_current_version() {
    let c = catalog(&["26.2-snapshot-1", "26.1"]);
    let lock = install(&spec(GamePolicy::LatestSnapshot, &[]), &c);
    // Switching to releases waits for one newer than the snapshot.
    assert!(up_to_date(&release(&[]), &lock, &c).is_empty());
}

#[test]
fn a_bump_reports_both_versions() {
    let c = catalog(GG);
    let lock = install(&release(&[]), &before(&c));
    let ch = change(&release(&[]), Some(&lock), &c);
    assert_eq!(ch.diff.game, Some((Some("26.1".into()), "26.2".into())));
}

#[test]
fn a_held_instance_stays() {
    let c = catalog(GG);
    let mut lock = install(&release(&[]), &before(&c));
    lock.game.held = true;
    assert!(up_to_date(&release(&[]), &lock, &c).is_empty());
    lock.game.held = false;
    assert_eq!(change(&release(&[]), Some(&lock), &c).lock.game.version, "26.2".into());
}

// --- Suspending and restoring ---

#[test]
fn a_mod_without_a_version_is_suspended_and_restored() {
    let mut c = catalog(GG);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "zoom", &[G, GG], &[]);
    let s = release(&["sodium", "zoom"]);
    let old = install(&s, &before(&c));

    let bumped = change(&s, Some(&old), &c);
    assert_suspended(&bumped.lock, "sodium", no_version("26.2"));
    assert_active(&bumped.lock, "zoom", "zoom-2");
    assert_eq!(
        get(&bumped.lock, "sodium").version_id,
        Some("sodium-1".into()),
        "its last good version is remembered"
    );

    add(&mut c, "sodium", &[G, GG], &[]);
    let restored = change(&s, Some(&bumped.lock), &c);
    assert_active(&restored.lock, "sodium", "sodium-2");
    assert_eq!(restored.diff.mods.len(), 1);
    assert_eq!(restored.diff.mods[0].kind, ChangeKind::Restored);
    assert_eq!(restored.diff.game, None);
}

#[test]
fn suspending_cascades_through_dependencies() {
    let mut c = catalog(GG);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "iris", &[GG], &["sodium"]);
    add(&mut c, "iris-extras", &[GG], &["iris"]);
    let s = release(&["sodium", "iris", "iris-extras"]);
    let old = install(&s, &before(&c));
    let lock = change(&s, Some(&old), &c).lock;
    assert_suspended(&lock, "sodium", no_version("26.2"));
    assert_suspended(&lock, "iris", Reason::Needs(key("sodium")));
    assert_suspended(&lock, "iris-extras", Reason::Needs(key("iris")));
}

#[test]
fn without_a_loader_the_instance_runs_vanilla() {
    let mut c = catalog(GG);
    no_fabric(&mut c, "26.2");
    add(&mut c, "sodium", &[GG], &[]);
    let s = release(&["sodium"]);
    let old = install(&s, &before(&c));
    let lock = change(&s, Some(&old), &c).lock;
    assert_eq!(lock.loader, None);
    assert_suspended(&lock, "sodium", Reason::NoLoaderFor("26.2".into()));
}

#[test]
fn without_a_loader_a_required_mod_blocks() {
    let mut c = catalog(GG);
    no_fabric(&mut c, "26.2");
    add_with(&mut c, "create", &[GG], &[], BOTH);
    let s = release(&["create"]);
    let old = install(&s, &before(&c));
    let over = up_to_date(&s, &old, &c);
    assert_eq!(summary(&over), [("26.2".into(), "modrinth:create has no loader for 26.2".into())]);
}

#[test]
fn a_vanilla_instance_keeps_its_mods_without_blocking() {
    let mut c = catalog(GG);
    add_with(&mut c, "create", &[G], &[], BOTH);
    let s = release(&["create"]);
    let old = install(&s, &before(&c));
    let vanilla = Spec { loader: None, ..s };
    let lock = change(&vanilla, Some(&old), &c).lock;
    assert_eq!((&lock.loader, lock.game.version.as_str()), (&None, "26.2"));
    assert_suspended(&lock, "create", Reason::NoLoader);
}

// --- Droppable or required ---

#[test]
fn a_required_mod_blocks_the_bump_but_still_updates() {
    let mut c = catalog(GG);
    add_with(&mut c, "create", &[G], &[], BOTH);
    let s = release(&["create"]);
    let old = install(&s, &before(&c));
    let over = up_to_date(&s, &old, &c);
    assert_eq!(summary(&over), [("26.2".into(), "modrinth:create has no version for 26.2".into())]);

    add_with(&mut c, "create", &[G, G], &[], BOTH);
    let ch = change(&s, Some(&old), &c);
    assert_eq!(ch.lock.game.version, "26.1".into());
    assert_eq!(ch.passed_over.len(), 1);
    assert_active(&ch.lock, "create", "create-2");
}

#[test]
fn moves_to_the_newest_version_that_is_not_blocked() {
    let mut c = catalog(&["26.3", "26.2", "26.1"]);
    add_with(&mut c, "create", &[&["26.1", "26.2"]], &[], BOTH);
    let s = release(&["create"]);
    let old = install(&s, &before(&before(&c)));
    let ch = change(&s, Some(&old), &c);
    assert_eq!(ch.lock.game.version, "26.2".into());
    assert_eq!(summary(&ch.passed_over)[0].0, "26.3");
}

#[test]
fn blocked_only_when_the_current_version_is_too() {
    let mut c = catalog(G);
    let old = install(&release(&[]), &c);
    add_with(&mut c, "create", &[&["1.21"]], &[], BOTH);
    assert_eq!(blocked(&release(&["create"]), Some(&old), &c).len(), 1);
}

#[test]
fn the_user_decides_over_the_guess() {
    let mut c = catalog(GG);
    add_with(&mut c, "create", &[G], &[], BOTH);
    add(&mut c, "sodium", &[G], &[]);
    let mut s = release(&["create", "sodium"]);
    let old = install(&s, &before(&c));
    s.mods[0].droppable = Droppable::Yes;
    assert_eq!(change(&s, Some(&old), &c).lock.game.version, "26.2".into());
    s.mods[1].droppable = Droppable::No;
    let over = match resolve(&s, Some(&old), &c) {
        Plan::Change(ch) => {
            assert_eq!(ch.lock.game.version, "26.1".into());
            ch.passed_over
        }
        other => panic!("{other:#?}"),
    };
    assert!(over[0].why.to_string().contains("sodium"));
}

#[test]
fn a_client_only_jar_is_droppable() {
    let mut c = catalog(GG);
    add_with(&mut c, "hud", &[G], &[], BOTH);
    let s = release(&["hud"]);
    let old = install(&s, &before(&c));
    assert!(!get(&old, "hud").droppable);
    if let Jar::Read(meta) = &mut c.mods.get_mut(&key("hud")).unwrap()[0].jar {
        meta.environment = Environment::Client;
    }
    assert_suspended(&change(&s, Some(&old), &c).lock, "hud", no_version("26.2"));
}

#[test]
fn droppable_is_judged_by_the_version_that_was_running() {
    let mut c = catalog(GG);
    // Version 1 added blocks; the author calls version 2 client-only, but it
    // can't run because its dependency is missing.
    add_with(&mut c, "m", &[G, &["26.2"]], &[], BOTH);
    let versions = c.mods.get_mut(&key("m")).unwrap();
    versions[1].sides = CLIENT;
    versions[1].requires = vec![key("gone")];
    versions[1].jar = jar("m", "2.0", &[("gone", "*")]);
    let s = release(&["m"]);
    let old = install(&s, &before(&c));
    assert_eq!(up_to_date(&s, &old, &c).len(), 1);
}

#[test]
fn dependencies_inherit_droppable() {
    let mut c = catalog(GG);
    add_with(&mut c, "fabric-api", &[G], &[], BOTH);
    add(&mut c, "zoom", &[GG], &["fabric-api"]);
    let s = release(&["zoom"]);
    let old = install(&s, &before(&c));
    assert!(get(&old, "fabric-api").droppable);
    let lock = change(&s, Some(&old), &c).lock;
    assert_suspended(&lock, "zoom", Reason::Needs(key("fabric-api")));
    assert_suspended(&lock, "fabric-api", no_version("26.2"));
}

#[test]
fn a_dependency_of_a_required_mod_is_not_droppable() {
    let mut c = catalog(GG);
    add_with(&mut c, "fabric-api", &[G], &[], BOTH);
    add(&mut c, "zoom", &[GG], &["fabric-api"]);
    add_with(&mut c, "create", &[GG], &["fabric-api"], BOTH);
    let s = release(&["zoom", "create"]);
    let old = install(&s, &before(&c));
    assert!(!get(&old, "fabric-api").droppable);
    let over = up_to_date(&s, &old, &c);
    assert_eq!(over.len(), 1);
    assert!(over[0].why.to_string().starts_with("modrinth:create needs modrinth:fabric-api"));
}

#[test]
fn disabling_a_required_mod_does_not_block() {
    let mut c = catalog(GG);
    add_with(&mut c, "create", &[G], &[], BOTH);
    let mut s = release(&["create"]);
    let old = install(&s, &before(&c));
    s.mods[0].enabled = false;
    let lock = change(&s, Some(&old), &c).lock;
    assert_eq!(lock.game.version, "26.2".into());
    assert_eq!(get(&lock, "create").status, Status::Disabled);
    assert_eq!(get(&lock, "create").version_id, Some("create-1".into()));
}

// --- Choosing mod versions ---

#[test]
fn stable_channels_first() {
    let mut c = catalog(G);
    add(&mut c, "m", &[G, G, G], &[]);
    let versions = c.mods.get_mut(&key("m")).unwrap();
    versions[2].channel = Channel::Alpha;
    versions[1].channel = Channel::Beta;
    let newest = |c: &Snapshot| get(&install(&release(&["m"]), c), "m").version_id.clone().unwrap();
    assert_eq!(newest(&c), "m-1".into());
    c.mods.get_mut(&key("m")).unwrap().remove(0);
    assert_eq!(newest(&c), "m-2".into(), "a beta, when there is no release");
}

#[test]
fn exact_and_range_policies() {
    let mut c = catalog(G);
    add(&mut c, "m", &[G, G], &[]);
    let mut s = release(&["m"]);
    s.mods[0].policy = VersionPolicy::Range("1.x".parse().unwrap());
    assert_active(&install(&s, &c), "m", "m-1");

    s.mods[0].policy = VersionPolicy::Exact;
    let lock = install(&s, &c);
    assert_active(&lock, "m", "m-2");
    add(&mut c, "m", &[G, G, G], &[]);
    assert!(up_to_date(&s, &lock, &c).is_empty(), "stays on what was installed");
    s.mods[0].version = Some("m-1".into());
    assert_active(&change(&s, Some(&lock), &c).lock, "m", "m-1");
}

#[test]
fn a_jar_that_refuses_the_game_version_is_not_picked() {
    let mut c = catalog(GG);
    add(&mut c, "m", &[GG, GG], &[]);
    // The platform says 26.2 too, the jar doesn't.
    c.mods.get_mut(&key("m")).unwrap()[1].jar = jar("m", "2.0", &[("minecraft", "~26.1")]);
    assert_active(&install(&release(&["m"]), &c), "m", "m-1");
    assert_active(&install(&release(&["m"]), &before(&c)), "m", "m-2");
    c.mods.get_mut(&key("m")).unwrap()[0].jar = jar("m", "1.0", &[("fabricloader", ">=0.19")]);
    assert_suspended(&install(&release(&["m"]), &c), "m", no_version("26.2"));
}

#[test]
fn a_local_jar_goes_by_its_metadata_alone() {
    let mut c = catalog(GG);
    let local = ModKey::Local(Box::new(FileHash::from_bytes([7; 64])));
    let mut v = version("local", 1, &[], BOTH);
    v.jar = jar("mine", "1.0", &[("minecraft", "26.1")]);
    c.mods.insert(local.clone(), vec![v]);
    let mut s = release(&[]);
    s.mods = vec![ModSpec { droppable: Droppable::Yes, ..ModSpec::new(local) }];
    let old = install(&s, &before(&c));
    assert_eq!(old.mods[0].status, Status::Active);
    assert_eq!(change(&s, Some(&old), &c).lock.mods[0].reason, Some(no_version("26.2")));
}

// --- Dependencies ---

#[test]
fn missing_dependencies_are_added_and_dropped_again() {
    let mut c = catalog(G);
    add(&mut c, "fabric-api", &[G], &[]);
    add(&mut c, "lib", &[G], &["fabric-api"]);
    add(&mut c, "zoom", &[G], &["lib"]);
    let lock = install(&release(&["zoom"]), &c);
    assert_active(&lock, "lib", "lib-1");
    assert_active(&lock, "fabric-api", "fabric-api-1");
    assert!(change(&release(&[]), Some(&lock), &c).lock.mods.is_empty());
}

#[test]
fn a_dependency_of_something_suspended_is_not_installed() {
    let mut c = catalog(G);
    add(&mut c, "lib", &[G], &[]);
    add(&mut c, "zoom", &[G], &["lib", "gone"]);
    let lock = install(&release(&["zoom"]), &c);
    assert_suspended(&lock, "zoom", Reason::Needs(key("gone")));
    assert!(in_group(&lock, Group::User, "lib").is_none());
}

#[test]
fn a_disabled_dependency_suspends() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "iris", &[G], &["sodium"]);
    let mut s = release(&["sodium", "iris"]);
    s.mods[0].enabled = false;
    assert_suspended(&install(&s, &c), "iris", Reason::Needs(key("sodium")));
}

#[test]
fn circular_dependencies_resolve() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G], &["b"]);
    add(&mut c, "b", &[G], &["a"]);
    let lock = install(&release(&["a"]), &c);
    assert_active(&lock, "a", "a-1");
    assert_active(&lock, "b", "b-1");
}

#[test]
fn jar_version_ranges_are_enforced() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "iris", &[G], &[]);
    c.mods.get_mut(&key("iris")).unwrap()[0].jar = jar("iris", "1.0", &[("sodium", ">=2")]);
    let lock = install(&release(&["sodium", "iris"]), &c);
    assert_suspended(&lock, "iris", Reason::NeedsMod("sodium".into()));
    c.mods.get_mut(&key("sodium")).unwrap()[0].jar = jar("sodium", "2.1", &[]);
    assert_active(&install(&release(&["sodium", "iris"]), &c), "iris", "iris-1");
}

#[test]
fn bundled_jars_satisfy_dependencies() {
    let mut c = catalog(G);
    add(&mut c, "fabric-api", &[G], &[]);
    let Jar::Read(meta) = &mut c.mods.get_mut(&key("fabric-api")).unwrap()[0].jar else { panic!() };
    meta.provides.push(Provided {
        id: "fabric-rendering-v1".into(),
        version: "5.0.0".into(),
        environment: Environment::Any,
    });
    add(&mut c, "m", &[G], &["fabric-api"]);
    c.mods.get_mut(&key("m")).unwrap()[0].jar =
        jar("m", "1.0", &[("fabric-rendering-v1", ">=4"), ("java", ">=25")]);
    assert_active(&install(&release(&["m"]), &c), "m", "m-1");
}

#[test]
fn a_dependency_from_the_other_platform_is_not_duplicated() {
    let mut c = catalog(G);
    add(&mut c, "fabric-api", &[G], &[]);
    // CurseForge's Fabric API has the same mod id.
    let cf = ModKey::CurseForge("306612".into());
    let cf_versions = c.mods[&key("fabric-api")].clone();
    c.mods.insert(cf.clone(), cf_versions);
    add(&mut c, "m", &[G], &[]);
    c.mods.get_mut(&key("m")).unwrap()[0].requires = vec![cf];
    let lock = install(&release(&["fabric-api", "m"]), &c);
    assert_active(&lock, "m", "m-1");
    assert_eq!(lock.mods.len(), 2);
}

// --- Two passes ---

/// The keys a plan asks for, marking those as read afterwards.
fn read_round(s: &Spec, c: &mut Snapshot, jars: &Snapshot) -> Vec<String> {
    let Plan::NeedsFiles(files) = resolve(s, None, c) else { return Vec::new() };
    for f in &files {
        let jar = &jars.mods[&f.key].iter().find(|v| v.id == f.version).unwrap().jar;
        let versions = c.mods.get_mut(&f.key).unwrap();
        versions.iter_mut().find(|v| v.id == f.version).unwrap().jar = jar.clone();
    }
    files.iter().map(|f| f.version.to_string()).collect()
}

fn unread(jars: &Snapshot) -> Snapshot {
    let mut c = jars.clone();
    for v in c.mods.values_mut().flatten() {
        v.jar = Jar::Unread;
    }
    c
}

#[test]
fn the_users_mods_are_read_before_what_they_depend_on() {
    let mut jars = catalog(G);
    add(&mut jars, "lib", &[G], &[]);
    add(&mut jars, "m", &[G], &["lib"]);
    add(&mut jars, "n", &[G], &[]);
    let (s, mut c) = (release(&["m", "n"]), unread(&jars));
    assert_eq!(read_round(&s, &mut c, &jars), ["m-1", "n-1"]);
    assert_eq!(read_round(&s, &mut c, &jars), ["lib-1"]);
    assert_active(&install(&s, &c), "lib", "lib-1");
}

#[test]
fn the_jar_decides_what_a_mod_depends_on() {
    let mut jars = catalog(G);
    add(&mut jars, "lib", &[G], &[]);
    add(&mut jars, "m", &[G], &["lib", "gone"]);
    // The platform lists two dependencies, the jar none.
    jars.mods.get_mut(&key("m")).unwrap()[0].jar = jar("m", "1.0", &[]);
    let (s, mut c) = (release(&["m"]), unread(&jars));
    assert_eq!(read_round(&s, &mut c, &jars), ["m-1"], "lib isn't even downloaded");
    let lock = install(&s, &c);
    assert_active(&lock, "m", "m-1");
    assert_eq!(lock.mods.len(), 1);
}

#[test]
fn nothing_is_downloaded_for_a_version_that_stays_blocked() {
    let mut c = catalog(GG);
    add_with(&mut c, "create", &[G], &[], BOTH);
    add(&mut c, "sodium", &[G, &["26.2"]], &[]);
    let s = release(&["create", "sodium"]);
    let old = install(&s, &before(&c));
    c.mods.get_mut(&key("sodium")).unwrap()[1].jar = Jar::Unread;
    assert_eq!(up_to_date(&s, &old, &c).len(), 1);
}

// --- Version conflicts ---

fn set_breaks(c: &mut Snapshot, id: &str, n: usize, breaks: &[(&str, &str)]) {
    let Jar::Read(meta) = &mut c.mods.get_mut(&key(id)).unwrap()[n].jar else { panic!() };
    let dep = |(id, p): &(&str, &str)| JarDep { id: (*id).into(), versions: p.parse().unwrap() };
    meta.breaks = breaks.iter().map(dep).collect();
}

fn set_jar(c: &mut Snapshot, id: &str, n: usize, v: &str, depends: &[(&str, &str)]) {
    c.mods.get_mut(&key(id)).unwrap()[n].jar = jar(id, v, depends);
}

/// Sodium and Iris for 26.3 as they were in November 2026, if 0.9.4 had been
/// released the way its beta was.
fn sodium_and_iris() -> Snapshot {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G, G], &[]);
    add(&mut c, "iris", &[G, G], &["sodium"]);
    set_jar(&mut c, "sodium", 0, "0.9.3+mc26.3", &[]);
    set_jar(&mut c, "sodium", 1, "0.9.4+mc26.3", &[]);
    set_breaks(&mut c, "sodium", 1, &[("iris", "<=1.12.0"), ("embeddium", "*")]);
    set_jar(&mut c, "iris", 0, "1.11.6+mc26.3", &[("sodium", "0.9.x")]);
    set_jar(&mut c, "iris", 1, "1.11.7+mc26.3", &[("sodium", "0.9.x")]);
    c
}

#[test]
fn sodium_waits_for_iris() {
    let mut jars = sodium_and_iris();
    let s = release(&["sodium", "iris"]);
    let lock = install(&s, &jars);
    assert_active(&lock, "sodium", "sodium-1");
    assert_active(&lock, "iris", "iris-2");

    // Older versions of Iris can't help, so they aren't downloaded.
    let mut c = unread(&jars);
    assert_eq!(read_round(&s, &mut c, &jars), ["sodium-2", "iris-2"]);
    assert_eq!(read_round(&s, &mut c, &jars), ["sodium-1"]);
    assert_active(&install(&s, &c), "sodium", "sodium-1");

    // Once Iris has caught up, both move.
    add(&mut jars, "iris", &[&[], &[], G], &["sodium"]);
    set_jar(&mut jars, "iris", 4, "1.12.1+mc26.3", &[("sodium", "0.9.x")]);
    let lock = change(&s, Some(&lock), &jars).lock;
    assert_active(&lock, "sodium", "sodium-2");
    assert_active(&lock, "iris", "iris-3");
}

#[test]
fn a_dependency_is_held_where_its_dependent_accepts_it() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G, G, G], &[]);
    add(&mut c, "iris", &[G], &["sodium"]);
    set_jar(&mut c, "iris", 0, "1.0", &[("sodium", "<=2")]);
    // Whether the user added Sodium or it came along.
    assert_active(&install(&release(&["sodium", "iris"]), &c), "sodium", "sodium-2");
    assert_active(&install(&release(&["iris"]), &c), "sodium", "sodium-2");
    assert_active(&install(&release(&["sodium"]), &c), "sodium", "sodium-3");
}

#[test]
fn both_sides_move_when_neither_is_enough() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G, G], &[]);
    add(&mut c, "b", &[G, G], &[]);
    set_breaks(&mut c, "a", 1, &[("b", "*")]);
    set_breaks(&mut c, "b", 1, &[("a", "*")]);
    let lock = install(&release(&["a", "b"]), &c);
    assert_active(&lock, "a", "a-1");
    assert_active(&lock, "b", "b-1");
}

#[test]
fn a_beta_is_tried_only_after_every_release() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G], &[]);
    add(&mut c, "b", &[G, G, G], &[]);
    c.mods.get_mut(&key("b")).unwrap()[2].channel = Channel::Beta;
    set_breaks(&mut c, "a", 0, &[("b", "2.0")]);
    assert_active(&install(&release(&["a", "b"]), &c), "b", "b-1");
    set_breaks(&mut c, "a", 0, &[("b", "<=2.0")]);
    assert_active(&install(&release(&["a", "b"]), &c), "b", "b-3");
}

#[test]
fn unsolvable_breaks_suspend_the_side_that_costs_less() {
    let mut c = sodium_and_iris();
    for n in 0..2 {
        set_breaks(&mut c, "sodium", n, &[("iris", "<=1.12.0")]);
    }
    // Without Sodium, Iris would go too.
    let lock = install(&release(&["sodium", "iris"]), &c);
    assert_active(&lock, "sodium", "sodium-2");
    assert_suspended(&lock, "iris", Reason::IncompatibleWith(key("sodium")));

    // Much more than Sodium depends on Fabric API.
    let mut c = catalog(G);
    add(&mut c, "fabric-api", &[G], &[]);
    add(&mut c, "zoom", &[G], &["fabric-api"]);
    add(&mut c, "sodium", &[G], &[]);
    set_breaks(&mut c, "sodium", 0, &[("fabric-api", "<9")]);
    let lock = install(&release(&["sodium", "zoom"]), &c);
    assert_suspended(&lock, "sodium", Reason::IncompatibleWith(key("fabric-api")));
    assert_active(&lock, "zoom", "zoom-1");
}

#[test]
fn unsolvable_breaks_that_cost_the_same_suspend_the_one_named() {
    let mut c = sodium_and_iris();
    add(&mut c, "embeddium", &[G], &[]);
    set_breaks(&mut c, "sodium", 0, &[("embeddium", "*")]);
    for mods in [["sodium", "embeddium"], ["embeddium", "sodium"]] {
        let lock = install(&release(&mods), &c);
        assert_suspended(&lock, "embeddium", Reason::IncompatibleWith(key("sodium")));
        assert_active(&lock, "sodium", "sodium-2");
    }
}

#[test]
fn unsolvable_breaks_spare_the_side_that_is_not_droppable() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G], &[]);
    add(&mut c, "b", &[G], &[]);
    set_breaks(&mut c, "a", 0, &[("b", "*")]);
    let mut s = release(&["a", "b"]);
    s.mods[1].droppable = Droppable::No;
    assert_suspended(&install(&s, &c), "a", Reason::IncompatibleWith(key("b")));
    s.mods[0].droppable = Droppable::No;
    let whys: Vec<String> = blocked(&s, None, &c).iter().map(|b| b.why.to_string()).collect();
    assert_eq!(
        whys,
        ["modrinth:a can't run with modrinth:b", "modrinth:b can't run with modrinth:a"]
    );
    // What depends on a side counts too.
    add_with(&mut c, "c", &[G], &["a"], BOTH);
    let mut s = release(&["a", "b", "c"]);
    assert_suspended(&install(&s, &c), "b", Reason::IncompatibleWith(key("a")));
    s.mods[1].droppable = Droppable::No;
    assert_eq!(blocked(&s, None, &c).len(), 2);
}

#[test]
fn one_unsolvable_conflict_does_not_spoil_the_others() {
    let mut c = sodium_and_iris();
    add(&mut c, "a", &[G], &[]);
    add(&mut c, "b", &[G], &[]);
    set_breaks(&mut c, "a", 0, &[("b", "*")]);
    for mods in [["sodium", "iris", "a", "b"], ["a", "b", "iris", "sodium"]] {
        let lock = install(&release(&mods), &c);
        assert_active(&lock, "sodium", "sodium-1");
        assert_active(&lock, "iris", "iris-2");
        assert_active(&lock, "a", "a-1");
        assert_suspended(&lock, "b", Reason::IncompatibleWith(key("a")));
    }
}

#[test]
fn a_suspended_or_disabled_mod_conflicts_with_nothing() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G], &["gone"]);
    add(&mut c, "b", &[G, G], &[]);
    set_breaks(&mut c, "a", 0, &[("b", "2.0")]);
    let mut s = release(&["a", "b"]);
    assert_active(&install(&s, &c), "b", "b-2");
    s.mods[0].enabled = false;
    assert_active(&install(&s, &c), "b", "b-2");
}

#[test]
fn many_independent_conflicts_are_all_solved() {
    let mut c = catalog(G);
    let mut mods = Vec::new();
    for i in 0..10 {
        let (a, b) = (format!("a{i}"), format!("b{i}"));
        add(&mut c, &a, &[G; 5], &[]);
        add(&mut c, &b, &[G; 5], &[]);
        for n in 2..5 {
            set_breaks(&mut c, &a, n, &[(&b, ">=3")]);
        }
        mods.extend([a, b]);
    }
    let mods: Vec<&str> = mods.iter().map(String::as_str).collect();
    let lock = install(&release(&mods), &c);
    let suspended = lock.mods.iter().filter(|m| m.status != Status::Active).count();
    assert_eq!(suspended, 0);
}

#[test]
fn no_version_is_tried_that_would_cost_a_mod() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G], &["gone"]);
    add(&mut c, "a", &[&[], G], &[]);
    c.mods.get_mut(&key("a")).unwrap().remove(1);
    add(&mut c, "b", &[G], &[]);
    set_breaks(&mut c, "a", 1, &[("b", "*")]);
    // Version 1 of a doesn't break b, but it couldn't run itself.
    let lock = install(&release(&["a", "b"]), &c);
    assert_active(&lock, "a", "a-2");
    assert_suspended(&lock, "b", Reason::IncompatibleWith(key("a")));
}

#[test]
fn the_dependency_moves_before_its_dependent() {
    let mut c = catalog(G);
    add(&mut c, "lib", &[G, G], &[]);
    add(&mut c, "m", &[G, G], &["lib"]);
    set_jar(&mut c, "m", 1, "2.0", &[("lib", "<2")]);
    let lock = install(&release(&["m", "lib"]), &c);
    assert_active(&lock, "lib", "lib-1");
    assert_active(&lock, "m", "m-2");
}

#[test]
fn the_mod_that_breaks_moves_before_the_one_it_names() {
    let mut c = catalog(G);
    add(&mut c, "a", &[G, G], &[]);
    add(&mut c, "b", &[G, G], &[]);
    set_breaks(&mut c, "a", 1, &[("b", "2.0")]);
    let lock = install(&release(&["a", "b"]), &c);
    assert_active(&lock, "a", "a-1");
    assert_active(&lock, "b", "b-2");
}

#[test]
fn the_fewest_steps_win() {
    let mut c = catalog(G);
    for id in ["a", "b", "c"] {
        add(&mut c, id, &[G, G], &[]);
    }
    // Moving b instead of a would make c move too.
    set_breaks(&mut c, "a", 1, &[("b", "2.0")]);
    set_breaks(&mut c, "b", 0, &[("c", "2.0")]);
    let lock = install(&release(&["a", "b", "c"]), &c);
    assert_active(&lock, "a", "a-1");
    assert_active(&lock, "b", "b-2");
    assert_active(&lock, "c", "c-2");
}

#[test]
fn versions_that_cannot_help_are_not_downloaded() {
    let mut jars = sodium_and_iris();
    jars.mods.get_mut(&key("sodium")).unwrap().remove(0);
    let (s, mut c) = (release(&["sodium", "iris"]), unread(&jars));
    assert_eq!(read_round(&s, &mut c, &jars), ["sodium-2", "iris-2"]);
    assert!(read_round(&s, &mut c, &jars).is_empty());
    assert_suspended(&install(&s, &c), "iris", Reason::IncompatibleWith(key("sodium")));
}

#[test]
fn a_known_dependency_the_jar_does_not_want_is_not_downloaded() {
    let mut c = catalog(G);
    add(&mut c, "lib", &[G, G], &[]);
    add(&mut c, "real", &[G], &[]);
    add(&mut c, "m", &[G], &["lib", "real"]);
    set_jar(&mut c, "m", 0, "1.0", &[("real", "*")]);
    c.mods.get_mut(&key("lib")).unwrap()[1].jar = Jar::Unread;
    let lock = install(&release(&["m"]), &c);
    assert_active(&lock, "real", "real-1");
    assert_eq!(lock.mods.len(), 2);
}

#[test]
fn a_disabled_mod_is_not_replaced_from_the_other_platform() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "iris", &[G], &["sodium"]);
    let cf = ModKey::CurseForge("394468".into());
    let mut other = c.mods[&key("sodium")].clone();
    other[0].jar = Jar::Unread;
    c.mods.insert(cf.clone(), other);
    c.mods.get_mut(&key("iris")).unwrap()[0].requires = vec![cf.clone()];
    let mut s = release(&["sodium", "iris"]);
    s.mods[0].enabled = false;
    assert_suspended(&install(&s, &c), "iris", Reason::Needs(cf));
}

#[test]
fn only_real_dependents_decide_whether_a_dependency_is_droppable() {
    let mut c = catalog(G);
    add_with(&mut c, "lib", &[G], &[], BOTH);
    add(&mut c, "zoom", &[G], &["lib"]);
    // The platform says Create requires it, its jar doesn't.
    add_with(&mut c, "create", &[G], &["lib"], BOTH);
    set_jar(&mut c, "create", 0, "1.0", &[]);
    assert!(get(&install(&release(&["zoom", "create"]), &c), "lib").droppable);
}

#[test]
fn exact_pins_do_not_move() {
    let c = sodium_and_iris();
    let mut s = release(&["sodium", "iris"]);
    s.mods[0].policy = VersionPolicy::Exact;
    s.mods[0].version = Some("sodium-2".into());
    let lock = install(&s, &c);
    assert_active(&lock, "sodium", "sodium-2");
    assert_suspended(&lock, "iris", Reason::IncompatibleWith(key("sodium")));
}

#[test]
fn a_packs_versions_do_not_move() {
    let mut c = sodium_and_iris();
    let p1 = pack("p1", "1.0", 1, G, &[&c.mods[&key("iris")][1]]);
    c.packs.insert(key("pack"), vec![p1]);
    let mut s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["sodium"]);
    let lock = install(&s, &c);
    assert_active(&lock, "iris", "iris-2");
    assert_active(&lock, "sodium", "sodium-1");
    s.pack.as_mut().unwrap().disabled = vec!["iris".into()];
    assert_active(&change(&s, Some(&lock), &c).lock, "sodium", "sodium-2");
}

#[test]
fn a_break_on_the_game_or_the_loader_rules_a_version_out() {
    for (id, version) in [("minecraft", "26.1"), ("fabricloader", "<0.19")] {
        let mut c = catalog(G);
        add(&mut c, "m", &[G, G], &[]);
        set_breaks(&mut c, "m", 1, &[(id, version)]);
        assert_active(&install(&release(&["m"]), &c), "m", "m-1");
    }
}

#[test]
fn a_mod_that_bundles_what_it_breaks_runs() {
    let mut c = catalog(G);
    add(&mut c, "m", &[G], &[]);
    set_breaks(&mut c, "m", 0, &[("lib", "*")]);
    let Jar::Read(meta) = &mut c.mods.get_mut(&key("m")).unwrap()[0].jar else { panic!() };
    meta.provides.push(Provided {
        id: "lib".into(),
        version: "1.0".into(),
        environment: Environment::Any,
    });
    assert_active(&install(&release(&["m"]), &c), "m", "m-1");
}

#[test]
fn one_copy_that_fits_is_enough() {
    let mut c = catalog(G);
    add(&mut c, "old", &[G], &[]);
    add(&mut c, "new", &[G], &[]);
    add(&mut c, "m", &[G], &[]);
    for (id, version) in [("old", "1.0"), ("new", "2.0")] {
        let Jar::Read(meta) = &mut c.mods.get_mut(&key(id)).unwrap()[0].jar else { panic!() };
        meta.provides.push(Provided {
            id: "lib".into(),
            version: version.into(),
            environment: Environment::Any,
        });
    }
    set_breaks(&mut c, "m", 0, &[("lib", "<2")]);
    let lock = install(&release(&["old", "new", "m"]), &c);
    assert!(lock.mods.iter().all(|m| m.status == Status::Active));
    let lock = install(&release(&["old", "m"]), &c);
    assert!(lock.mods.iter().any(|m| m.status == Status::Suspended));
}

#[test]
fn nothing_is_fetched_by_hand_just_to_try_it() {
    let jars = sodium_and_iris();
    let s = release(&["sodium", "iris"]);
    let mut c = unread(&jars);
    c.mods.get_mut(&key("sodium")).unwrap()[0].manual_download = true;
    read_round(&s, &mut c, &jars);
    let Plan::NeedsFiles(files) = resolve(&s, None, &c) else {
        // Neither could be tried, so Iris is suspended.
        assert_suspended(&install(&s, &c), "iris", Reason::IncompatibleWith(key("sodium")));
        return;
    };
    assert!(files.iter().all(|f| !f.manual), "{files:?}");
}

#[test]
fn no_versions_are_tried_for_a_game_version_that_is_blocked_anyway() {
    let mut c = sodium_and_iris();
    c.mods.get_mut(&key("sodium")).unwrap()[0].jar = Jar::Unread;
    add_with(&mut c, "create", &[G], &["gone"], BOTH);
    let blockers = blocked(&release(&["sodium", "iris", "create"]), None, &c);
    assert!(blockers[0].why.to_string().starts_with("modrinth:create needs"));
}

// --- Packs ---

/// A catalog with Sodium, Iris and a pack of both for 26.1.
fn with_pack(games: &[&str]) -> Snapshot {
    let mut c = catalog(games);
    add(&mut c, "sodium", &[G, &["26.2"]], &[]);
    add(&mut c, "iris", &[G, &["26.2"]], &["sodium"]);
    let p = pack("p1", "1.0", 1, G, &[&c.mods[&key("sodium")][0], &c.mods[&key("iris")][0]]);
    c.packs.insert(key("pack"), vec![p]);
    c
}

fn add_pack_version(c: &mut Snapshot, id: &str, number: &str, published: i64, game: &str) {
    let i = if game == "26.1" { 0 } else { 1 };
    let mods = [c.mods[&key("sodium")][i].clone(), c.mods[&key("iris")][i].clone()];
    let p = pack(id, number, published, &[game], &[&mods[0], &mods[1]]);
    c.packs.get_mut(&key("pack")).unwrap().push(p);
}

fn pack_id(lock: &Lock) -> String {
    lock.pack.as_ref().unwrap().version_id.to_string()
}

fn with(policy: GamePolicy, pack: PackPolicy, mods: &[&str]) -> Spec {
    Spec { pack: Some(pack_spec(pack)), ..spec(policy, mods) }
}

fn policy(pack: VersionPolicy, mc: GameAxis) -> PackPolicy {
    PackPolicy { pack, mc, channel: Channel::Release }
}

fn range(s: &str) -> VersionPolicy {
    VersionPolicy::Range(s.parse().unwrap())
}

fn follow(p: PackPolicy) -> Spec {
    with(GamePolicy::FollowPack, p, &[])
}

#[test]
fn follow_pack_takes_its_game_version() {
    let mut c = with_pack(GG);
    let s = follow(PackPolicy::LATEST);
    let lock = install(&s, &c);
    assert_eq!((lock.game.version.as_str(), pack_id(&lock).as_str()), ("26.1", "p1"));
    add_pack_version(&mut c, "p2", "2.0", 2, "26.2");
    let ch = change(&s, Some(&lock), &c);
    assert_eq!((ch.lock.game.version.as_str(), pack_id(&ch.lock).as_str()), ("26.2", "p2"));
    assert_eq!(ch.diff.game, Some((Some("26.1".into()), "26.2".into())));
}

#[test]
fn pack_policies_limit_each_axis() {
    let mut c = with_pack(GG);
    let lock = install(&follow(PackPolicy::LATEST), &c);
    add_pack_version(&mut c, "p1.1", "1.1", 2, "26.1");
    add_pack_version(&mut c, "p2", "2.0", 3, "26.1");
    add_pack_version(&mut c, "p3", "3.0", 4, "26.2");
    add_pack_version(&mut c, "p1.2", "1.2", 5, "26.2");
    let next = |p| match resolve(&follow(p), Some(&lock), &c) {
        Plan::Change(ch) => pack_id(&ch.lock),
        Plan::UpToDate { .. } => "p1".into(),
        other => panic!("{other:#?}"),
    };
    let mc = |s: &str| GameAxis::Range(s.parse().unwrap());
    assert_eq!(next(PackPolicy::EXACT), "p1");
    assert_eq!(next(PackPolicy::LATEST), "p3");
    assert_eq!(next(policy(range("1.x"), GameAxis::Same)), "p1.1");
    assert_eq!(next(policy(range("1.x"), GameAxis::Any)), "p1.2");
    assert_eq!(next(policy(VersionPolicy::Latest, GameAxis::Same)), "p2");
    assert_eq!(next(policy(VersionPolicy::Latest, mc("26.1.x"))), "p2");
    assert_eq!(next(policy(VersionPolicy::Latest, mc("26.x"))), "p3");
}

#[test]
fn pack_channels() {
    let mut c = with_pack(G);
    let mut p = PackPolicy::LATEST;
    let lock = install(&follow(p.clone()), &c);
    add_pack_version(&mut c, "p2", "2.0", 2, "26.1");
    c.packs.get_mut(&key("pack")).unwrap()[1].channel = Channel::Beta;
    assert!(up_to_date(&follow(p.clone()), &lock, &c).is_empty());
    p.channel = Channel::Beta;
    assert_eq!(pack_id(&change(&follow(p), Some(&lock), &c).lock), "p2");
}

#[test]
fn a_backported_pack_version_does_not_go_back() {
    let mut c = with_pack(GG);
    add_pack_version(&mut c, "p2", "2.0", 2, "26.2");
    let s = follow(PackPolicy::LATEST);
    let lock = install(&s, &c);
    // Published later, but for the older game version.
    add_pack_version(&mut c, "p1.1", "1.1", 3, "26.1");
    assert!(up_to_date(&s, &lock, &c).is_empty());
}

#[test]
fn packs_without_numbers_go_by_date() {
    let mut c = with_pack(G);
    let versions = c.packs.get_mut(&key("pack")).unwrap();
    versions[0].number = "Spring".into();
    add_pack_version(&mut c, "p2", "Autumn", 2, "26.1");
    assert_eq!(pack_id(&install(&follow(PackPolicy::LATEST), &c)), "p2");
    let why = summary(&blocked(&follow(policy(range("1.x"), GameAxis::Any)), None, &c));
    assert!(why[0].1.contains("isn't numbered"), "{why:?}");
}

#[test]
fn a_tracking_instance_ignores_the_packs_mc_axis() {
    let mut c = with_pack(GG);
    let s = with(GamePolicy::LatestRelease, policy(VersionPolicy::Latest, GameAxis::Same), &[]);
    let old = install(&s, &before(&c));
    add_pack_version(&mut c, "p2", "2.0", 2, "26.2");
    let lock = change(&s, Some(&old), &c).lock;
    assert_eq!((lock.game.version.as_str(), pack_id(&lock).as_str()), ("26.2", "p2"));
}

#[test]
fn a_droppable_pack_that_falls_behind_is_suspended_and_restored() {
    let mut c = with_pack(GG);
    add(&mut c, "zoom", &[G, GG], &[]);
    let s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &["zoom"]);
    let old = install(&s, &before(&c));
    let lock = change(&s, Some(&old), &c).lock;
    let locked = lock.pack.as_ref().unwrap();
    assert_eq!((locked.status, locked.version_id.as_str()), (PackStatus::Suspended, "p1"));
    assert_suspended(&lock, "sodium", Reason::PackSuspended);
    assert_active(&lock, "zoom", "zoom-2");

    add_pack_version(&mut c, "p2", "2.0", 2, "26.2");
    let ch = change(&s, Some(&lock), &c);
    assert_eq!(ch.lock.pack.as_ref().unwrap().status, PackStatus::Active);
    assert_active(&ch.lock, "sodium", "sodium-2");
}

#[test]
fn a_required_pack_that_falls_behind_blocks() {
    let mut c = with_pack(GG);
    let mut s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &[]);
    let old = install(&s, &before(&c));
    s.pack.as_mut().unwrap().droppable = Droppable::No;
    assert_eq!(up_to_date(&s, &old, &c).len(), 1);

    // By itself too, when one of its mods isn't droppable.
    s.pack.as_mut().unwrap().droppable = Droppable::Auto;
    add_with(&mut c, "create", &[G], &[], BOTH);
    let create = PackMod { key: key("create"), version: c.mods[&key("create")][0].clone() };
    let p1 = &mut c.packs.get_mut(&key("pack")).unwrap()[0];
    p1.contents.as_mut().unwrap().mods.push(create);
    let old = install(&s, &before(&c));
    assert_eq!(up_to_date(&s, &old, &c).len(), 1);
}

#[test]
fn the_packs_copy_shadows_the_users() {
    let mut c = with_pack(G);
    add(&mut c, "sodium", &[G], &[]); // a newer build than the pack's
    let s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["sodium"]);
    let lock = install(&s, &c);
    let user = in_group(&lock, Group::User, "sodium").unwrap();
    assert_eq!(user.status, Status::Shadowed);
    assert_eq!(user.shadowed_by, Some(ShadowedBy::Pack(PackWord::Pack)));
    let packs = in_group(&lock, Group::Pack, "sodium").unwrap();
    assert_eq!(packs.version_id, Some("sodium-1".into()));

    // It comes back when the pack drops the mod, and the pack's Iris uses it.
    let iris = c.mods[&key("iris")][0].clone();
    let p2 = pack("p2", "2.0", 2, G, &[&iris]);
    c.packs.get_mut(&key("pack")).unwrap().push(p2);
    let lock = change(&s, Some(&lock), &c).lock;
    assert_eq!(get(&lock, "sodium").group, Group::User);
    assert_eq!(get(&lock, "sodium").status, Status::Active);
    assert_eq!(get(&lock, "iris").status, Status::Active);
}

#[test]
fn shadowing_works_across_platforms() {
    let mut c = with_pack(G);
    let cf = ModKey::CurseForge("394468".into());
    let sodium = c.mods[&key("sodium")].clone();
    c.mods.insert(cf.clone(), sodium);
    let mut s = follow(PackPolicy::LATEST);
    s.mods = vec![ModSpec::new(cf.clone())];
    let lock = install(&s, &c);
    let user = lock.mods.iter().find(|m| m.key == cf).unwrap();
    assert_eq!(user.status, Status::Shadowed);
}

#[test]
fn a_mod_without_a_version_is_shadowed_rather_than_blocking() {
    // The pack brings the mod along, so the user's copy isn't missing.
    let mut c = with_pack(G);
    c.mods.get_mut(&key("sodium")).unwrap().retain(|v| !v.game_versions.contains(&"26.1".into()));
    let mut s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["sodium"]);
    s.mods[0].droppable = Droppable::No;
    let lock = install(&s, &c);
    assert_eq!(in_group(&lock, Group::User, "sodium").unwrap().status, Status::Shadowed);
}

#[test]
fn disabled_pack_mods_stay_disabled_across_updates() {
    let mut c = with_pack(G);
    let mut s = follow(PackPolicy::LATEST);
    s.pack.as_mut().unwrap().disabled = vec!["iris".into()];
    let lock = install(&s, &c);
    assert_eq!(get(&lock, "iris").status, Status::Disabled);
    add_pack_version(&mut c, "p2", "2.0", 2, "26.1");
    let lock = change(&s, Some(&lock), &c).lock;
    assert_eq!(pack_id(&lock), "p2");
    assert_eq!(get(&lock, "iris").status, Status::Disabled);
    assert_eq!(get(&lock, "sodium").status, Status::Active);
}

#[test]
fn dependencies_resolve_across_groups() {
    let mut c = with_pack(G);
    add(&mut c, "sodium-extra", &[G], &["sodium"]);
    let mut s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["sodium-extra"]);
    let lock = install(&s, &c);
    assert_active(&lock, "sodium-extra", "sodium-extra-1");
    assert_eq!(get(&lock, "sodium").group, Group::Pack);
    s.pack.as_mut().unwrap().disabled = vec!["sodium".into()];
    let lock = change(&s, Some(&lock), &c).lock;
    assert_suspended(&lock, "sodium-extra", Reason::Needs(key("sodium")));
}

#[test]
fn a_packs_missing_dependency_is_added_to_the_pack_group() {
    let mut c = with_pack(G);
    let iris = c.mods[&key("iris")][0].clone();
    c.packs.insert(key("pack"), vec![pack("p1", "1.0", 1, G, &[&iris])]);
    let lock = install(&follow(PackPolicy::LATEST), &c);
    assert_eq!(get(&lock, "sodium").group, Group::Pack);
    assert_active(&lock, "sodium", "sodium-1");
}

#[test]
fn an_unread_pack_is_asked_for_first() {
    let mut c = with_pack(G);
    c.packs.get_mut(&key("pack")).unwrap()[0].contents = None;
    let Plan::NeedsFiles(files) = resolve(&follow(PackPolicy::LATEST), None, &c) else { panic!() };
    assert_eq!((files.len(), files[0].kind), (1, NeededKind::Pack));
}

#[test]
fn the_packs_file_decides_its_game_version() {
    // Listed for both, but the file names 26.1.
    let mut c = with_pack(GG);
    c.packs.get_mut(&key("pack")).unwrap()[0].game_versions = vec!["26.2".into(), "26.1".into()];
    assert_eq!(install(&follow(PackPolicy::LATEST), &c).game.version.as_str(), "26.1");
    let s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &[]);
    let Plan::Change(ch) = resolve(&s, None, &c) else { panic!() };
    assert_eq!(ch.lock.game.version.as_str(), "26.1");
    let why = summary(&ch.passed_over);
    assert_eq!(why, [("26.2".into(), "the pack modrinth:pack has no matching version".into())]);
    // Until it has been read, the listing is all there is.
    c.packs.get_mut(&key("pack")).unwrap()[0].contents = None;
    let Plan::NeedsFiles(files) = resolve(&s, None, &c) else { panic!() };
    assert_eq!(files[0].kind, NeededKind::Pack);
}

/// Sodium and Iris for 26.1, and a pack of both that names this Fabric Loader
/// version. Loader versions for 26.1 are a beta, 0.18.1 and 0.17.0.
fn pack_naming(loader: &str) -> Snapshot {
    let mut c = with_pack(G);
    let versions = [("0.19.0-beta.1", false), ("0.18.1", true), ("0.17.0", true)];
    let versions = versions.map(|(v, stable)| LoaderVersion { version: v.into(), stable });
    c.loaders.insert((Loader::Fabric, "26.1".into()), versions.into());
    set_loader(&mut c, 0, loader);
    c
}

fn set_loader(c: &mut Snapshot, i: usize, loader: &str) {
    let contents = c.packs.get_mut(&key("pack")).unwrap()[i].contents.as_mut().unwrap();
    contents.loader.as_mut().unwrap().version = loader.into();
}

fn exact_loader(s: &mut Spec, version: &str) {
    let loader = s.loader.as_mut().unwrap();
    (loader.policy, loader.version) = (LoaderPolicy::Exact, Some(version.into()));
}

#[test]
fn the_loader_is_no_older_than_the_packs() {
    let s = follow(PackPolicy::LATEST);
    let loader = |named: &str| install(&s, &pack_naming(named)).loader.unwrap().version;
    assert_eq!(loader("0.16.0"), "0.18.1"); // not listed, but older
    assert_eq!(loader("0.18.1"), "0.18.1");
    assert_eq!(loader("0.19.0-beta.1"), "0.19.0-beta.1");
    assert_eq!(loader("0.18.5"), "0.19.0-beta.1"); // not listed, read as a number
}

#[test]
fn a_loader_version_that_cant_be_compared_is_warned_about() {
    let s = follow(PackPolicy::LATEST);
    let ch = change(&s, None, &pack_naming("dev"));
    assert_eq!(ch.lock.loader.unwrap().version, "0.18.1");
    let warnings: Vec<String> = ch.warnings.iter().map(ToString::to_string).collect();
    assert_eq!(
        warnings,
        ["the pack modrinth:pack names Fabric Loader dev, and it can't be told whether 0.18.1 \
          is as new; if the game doesn't start, a newer loader may help"]
    );
    assert!(change(&s, None, &pack_naming("0.18.1")).warnings.is_empty());
    assert!(change(&s, None, &pack_naming("0.16.0")).warnings.is_empty());
}

#[test]
fn a_pack_version_that_needs_a_newer_loader_is_passed_over() {
    let mut c = pack_naming("0.17.0");
    let mut s = follow(PackPolicy::LATEST);
    exact_loader(&mut s, "0.17.0");
    let lock = install(&s, &c);
    add_pack_version(&mut c, "p2", "2.0", 2, "26.1");
    set_loader(&mut c, 1, "0.18.1");
    assert!(up_to_date(&s, &lock, &c).is_empty());
    // Moving the loader up lets it update.
    exact_loader(&mut s, "0.18.1");
    let ch = change(&s, Some(&lock), &c);
    assert_eq!(pack_id(&ch.lock), "p2");
    assert_eq!(ch.lock.loader.unwrap().version, "0.18.1");
}

#[test]
fn a_pack_that_only_runs_on_a_newer_loader_says_so() {
    let needs = |named: &str| {
        "the pack modrinth:pack needs Fabric Loader ".to_owned() + named + " or newer"
    };
    // Newer than any there is, for an instance that follows the pack.
    let c = pack_naming("0.20.0");
    let why = summary(&blocked(&follow(PackPolicy::LATEST), None, &c));
    assert_eq!(why, [("-".into(), needs("0.20.0"))]);

    // Newer than the one the instance is pinned to, for one that doesn't.
    let c = pack_naming("0.18.1");
    let mut s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &[]);
    s.pack.as_mut().unwrap().droppable = Droppable::No;
    exact_loader(&mut s, "0.17.0");
    let why = summary(&blocked(&s, None, &c));
    assert_eq!(why, [("26.1".into(), needs("0.18.1"))]);
}

#[test]
fn a_packs_own_jars_are_known_by_their_hash() {
    let mut c = with_pack(G);
    let hash = FileHash::from_bytes([9; 64]);
    let local = ModKey::Local(Box::new(hash));
    let mut v = version("bundled", 1, &[], BOTH);
    (v.jar, v.file, v.loaders) = (jar("lib", "1.0", &[]), Some(hash), Vec::new());
    let contents = c.packs.get_mut(&key("pack")).unwrap()[0].contents.as_mut().unwrap();
    contents.mods.push(PackMod { key: local.clone(), version: v });
    // A mod of the user's needs it, and the user has the same jar too.
    add(&mut c, "lib", &[G], &[]);
    add(&mut c, "needs-lib", &[G], &["lib"]);
    let mut s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["needs-lib"]);
    s.mods.push(ModSpec::new(local.clone()));
    let lock = install(&s, &c);
    let pack_copy = lock.mods.iter().find(|m| m.key == local && m.group == Group::Pack).unwrap();
    assert_eq!((pack_copy.status, pack_copy.file), (Status::Active, Some(hash)));
    assert_eq!(pack_copy.mod_id.as_deref(), Some("lib"));
    let users = lock.mods.iter().find(|m| m.key == local && m.group == Group::User).unwrap();
    assert_eq!(users.status, Status::Shadowed);
    assert_active(&lock, "needs-lib", "needs-lib-1");
    assert!(lock.mods.iter().all(|m| m.key != key("lib")), "{:#?}", lock.mods);

    // One that hasn't been read is asked for like any other.
    let contents = c.packs.get_mut(&key("pack")).unwrap()[0].contents.as_mut().unwrap();
    contents.mods.last_mut().unwrap().version.jar = Jar::Unread;
    let Plan::NeedsFiles(files) = resolve(&s, None, &c) else { panic!() };
    assert!(files.iter().any(|f| f.key == local && f.kind == NeededKind::Mod), "{files:#?}");
}

#[test]
fn a_packs_files_the_user_turned_off_are_left_out() {
    let mut c = with_pack(G);
    let file = |path: &str, n: u8| PackFile {
        path: path.parse().unwrap(),
        hash: FileHash::from_bytes([n; 64]),
    };
    let contents = c.packs.get_mut(&key("pack")).unwrap()[0].contents.as_mut().unwrap();
    contents.files = vec![file("config/a.toml", 1), file("resourcepacks/b.zip", 2)];
    let mut s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &[]);
    s.pack.as_mut().unwrap().disabled = vec!["resourcepacks/b.zip".into()];
    let lock = install(&s, &c);
    assert_eq!(lock.pack.unwrap().files, [file("config/a.toml", 1)]);
}

#[test]
fn removing_or_replacing_the_pack_forgets_its_mods() {
    let mut c = with_pack(G);
    let mut s = with(GamePolicy::LatestRelease, PackPolicy::LATEST, &[]);
    let lock = install(&s, &c);
    let other = pack("o1", "1.0", 1, G, &[]);
    c.packs.insert(key("other"), vec![other]);
    s.pack.as_mut().unwrap().key = key("other");
    let replaced = change(&s, Some(&lock), &c).lock;
    assert_eq!(pack_id(&replaced), "o1");
    assert!(replaced.mods.is_empty());
    s.pack = None;
    let removed = change(&s, Some(&lock), &c).lock;
    assert!(removed.pack.is_none() && removed.mods.is_empty());
}

#[test]
fn a_different_pack_does_not_inherit_the_old_ones_mods() {
    let mut c = with_pack(G);
    let mut s = follow(PackPolicy::LATEST);
    let lock = install(&s, &c);
    let mut o = pack("o1", "1.0", 1, G, &[&c.mods[&key("sodium")][0]]);
    // Disabled, so the lock shows the last good version: there is none here.
    s.pack.as_mut().unwrap().disabled = vec!["sodium".into()];
    s.pack.as_mut().unwrap().key = key("other");
    o.number = "0.1".into();
    c.packs.insert(key("other"), vec![o]);
    let lock = change(&s, Some(&lock), &c).lock;
    assert_eq!(get(&lock, "sodium").version_id, None);
}

#[test]
fn a_disabled_dependent_does_not_make_a_dependency_required() {
    let mut c = catalog(G);
    add_with(&mut c, "fabric-api", &[G], &[], BOTH);
    add(&mut c, "zoom", &[G], &["fabric-api"]);
    add_with(&mut c, "create", &[G], &["fabric-api"], BOTH);
    let mut s = release(&["zoom", "create"]);
    s.mods[1].enabled = false;
    assert!(get(&install(&s, &c), "fabric-api").droppable);
}

#[test]
fn a_blocked_current_version_does_not_go_back() {
    let mut c = catalog(GG);
    let old = install(&release(&[]), &c);
    add_with(&mut c, "create", &[G], &[], BOTH);
    let why = summary(&blocked(&release(&["create"]), Some(&old), &c));
    assert_eq!(why, [("26.2".into(), "modrinth:create has no version for 26.2".into())]);
}

#[test]
fn a_newer_pack_version_for_an_older_game_is_not_taken() {
    let mut c = with_pack(GG);
    add_pack_version(&mut c, "p2", "2.0", 2, "26.2");
    let s = follow(PackPolicy::LATEST);
    let lock = install(&s, &c);
    add_pack_version(&mut c, "p3", "3.0", 3, "26.1");
    assert!(up_to_date(&s, &lock, &c).is_empty());
}

#[test]
fn a_blocked_pack_version_does_not_go_back() {
    let mut c = with_pack(G);
    let sodium = c.mods[&key("sodium")][0].clone();
    c.packs.get_mut(&key("pack")).unwrap().push(pack("p2", "2.0", 2, G, &[&sodium]));
    let mut s = follow(PackPolicy::LATEST);
    let lock = install(&s, &c);
    assert_eq!(pack_id(&lock), "p2");
    // A required mod that would only work with p1, which had Iris.
    add_with(&mut c, "m", &[G], &[], BOTH);
    c.mods.get_mut(&key("m")).unwrap()[0].jar = jar("m", "1.0", &[("iris", "*")]);
    s.mods = vec![ModSpec::new(key("m"))];
    assert_eq!(blocked(&s, Some(&lock), &c).len(), 1);
}

#[test]
fn a_required_mod_shadowed_by_a_suspended_copy_blocks() {
    let mut c = with_pack(G);
    let p1 = &mut c.packs.get_mut(&key("pack")).unwrap()[0];
    let sodium = &mut p1.contents.as_mut().unwrap().mods[0].version;
    sodium.jar = jar("sodium", "1.0", &[("gone", "*")]);
    let mut s = with(GamePolicy::FollowPack, PackPolicy::LATEST, &["sodium"]);
    install(&s, &c);
    s.mods[0].droppable = Droppable::No;
    assert_eq!(blocked(&s, None, &c).len(), 1);
}

// --- Resource and shader packs ---

#[test]
fn resource_packs_are_always_droppable() {
    let mut c = catalog(GG);
    c.mods.insert(
        key("rp"),
        vec![ModVersion { loaders: vec![], ..version("rp-1", 1, G, Sides::default()) }],
    );
    let mut s = release(&[]);
    s.loader = None;
    s.resource_packs = vec![ModSpec::new(key("rp"))];
    let old = install(&s, &before(&c));
    assert_eq!(old.resource_packs[0].status, Status::Active);
    let lock = change(&s, Some(&old), &c).lock;
    assert_eq!(lock.resource_packs[0].status, Status::Suspended);
    assert_eq!(lock.resource_packs[0].version_id, Some("rp-1".into()));
}

#[test]
fn a_pack_whose_hash_isnt_known_is_asked_for() {
    let mut c = catalog(G);
    let unhashed = |id, manual| ModVersion {
        loaders: vec![],
        file: None,
        manual_download: manual,
        ..version(id, 1, G, Sides::default())
    };
    c.mods.insert(key("rp"), vec![unhashed("rp-1", false)]);
    c.mods.insert(key("sp"), vec![unhashed("sp-1", true)]);
    let mut s = release(&[]);
    s.resource_packs = vec![ModSpec::new(key("rp"))];
    s.shader_packs = vec![ModSpec::new(key("sp"))];
    let Plan::NeedsFiles(files) = resolve(&s, None, &c) else { panic!() };
    let asked: Vec<_> = files.iter().map(|f| (f.kind, f.version.as_str(), f.manual)).collect();
    assert_eq!(
        asked,
        [(NeededKind::ResourcePack, "rp-1", false), (NeededKind::ShaderPack, "sp-1", true)]
    );
    // Once downloaded, its hash is known.
    for list in c.mods.values_mut() {
        list[0].file = Some(FileHash::from_bytes([1; 64]));
    }
    let lock = install(&s, &c);
    assert!(lock.resource_packs.iter().chain(&lock.shader_packs).all(|p| p.file.is_some()));
}

// --- File names ---

#[test]
fn what_is_left_out_keeps_the_name_of_its_last_good_file() {
    let mut c = catalog(GG);
    add(&mut c, "sodium", &[G], &[]);
    c.mods.insert(
        key("rp"),
        vec![ModVersion { loaders: vec![], ..version("rp-1", 1, G, Sides::default()) }],
    );
    let mut s = release(&["sodium"]);
    s.resource_packs = vec![ModSpec::new(key("rp"))];
    let names = |l: &Lock| {
        (l.mods[0].file_name.clone().unwrap(), l.resource_packs[0].file_name.clone().unwrap())
    };
    let expected = ("sodium-1.jar".parse().unwrap(), "rp-1.jar".parse().unwrap());
    let old = install(&s, &before(&c));
    assert_eq!(names(&old), expected);
    let lock = change(&s, Some(&old), &c).lock;
    assert_suspended(&lock, "sodium", no_version(GG[0]));
    assert_eq!(names(&lock), expected);
}

#[test]
fn a_runtime_without_loader_or_mods_resolves() {
    let s = Spec { loader: None, ..release(&[]) };
    let lock = install(&s, &catalog(G));
    assert!(lock.loader.is_none() && lock.mods.is_empty());
}

// --- Servers ---

fn server(mods: &[&str]) -> Spec {
    let mut s = release(mods);
    s.game.side = Side::Server;
    s
}

const SERVER: Sides = Sides { client: Support::Unsupported, server: Support::Required };

#[test]
fn a_server_leaves_client_only_mods_out() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G], &[]);
    add(&mut c, "iris", &[G], &["sodium"]);
    add_with(&mut c, "lithium", &[G], &[], BOTH);
    let lock = install(&server(&["iris", "lithium"]), &c);
    assert_eq!(get(&lock, "iris").status, Status::OtherSide);
    assert!(lock.mods.iter().all(|m| m.key != key("sodium")), "nothing runs that needs it");
    assert_active(&lock, "lithium", "lithium-1");
}

#[test]
fn a_client_leaves_server_only_mods_out() {
    let mut c = catalog(G);
    add_with(&mut c, "backups", &[G], &[], SERVER);
    assert_eq!(get(&install(&release(&["backups"]), &c), "backups").status, Status::OtherSide);
    assert_active(&install(&server(&["backups"]), &c), "backups", "backups-1");
}

#[test]
fn the_jar_alone_can_say_it_is_for_the_other_side() {
    let mut c = catalog(G);
    add_with(&mut c, "zoom", &[G], &[], BOTH);
    let Jar::Read(meta) = &mut c.mods.get_mut(&key("zoom")).unwrap()[0].jar else { panic!() };
    meta.environment = Environment::Client;
    assert_eq!(get(&install(&server(&["zoom"]), &c), "zoom").status, Status::OtherSide);
    assert_active(&install(&release(&["zoom"]), &c), "zoom", "zoom-1");
}

#[test]
fn a_server_mod_that_needs_a_client_only_one_is_blocked() {
    let mut c = catalog(G);
    add(&mut c, "lib", &[G], &[]);
    add_with(&mut c, "m", &[G], &["lib"], BOTH);
    let why = Why::Mod { key: key("m"), reason: Reason::Needs(key("lib")) };
    assert_eq!(blocked(&server(&["m"]), None, &c)[0].why, why);
    assert_active(&install(&release(&["m"]), &c), "m", "m-1");
}

#[test]
fn a_jar_bundled_for_the_client_provides_nothing_on_a_server() {
    let mut c = catalog(G);
    add_with(&mut c, "api", &[G], &[], BOTH);
    let Jar::Read(meta) = &mut c.mods.get_mut(&key("api")).unwrap()[0].jar else { panic!() };
    let environment = Environment::Client;
    meta.provides.push(Provided { id: "api-client".into(), version: "1.0".into(), environment });
    add_with(&mut c, "m", &[G], &["api"], BOTH);
    c.mods.get_mut(&key("m")).unwrap()[0].jar = jar("m", "1.0", &[("api-client", "*")]);
    assert_active(&install(&release(&["m"]), &c), "m", "m-1");
    let why = Why::Mod { key: key("m"), reason: Reason::NeedsMod("api-client".into()) };
    assert_eq!(blocked(&server(&["m"]), None, &c)[0].why, why);
}

#[test]
fn a_packs_client_only_mods_stay_out_of_a_server() {
    let mut c = with_pack(G);
    let lithium = ModVersion { jar: jar("lithium", "1.0", &[]), ..version("l1", 1, G, BOTH) };
    let p = &mut c.packs.get_mut(&key("pack")).unwrap()[0];
    let contents = p.contents.as_mut().unwrap();
    contents.mods.push(PackMod { key: key("lithium"), version: lithium });
    let mut s = follow(PackPolicy::LATEST);
    s.game.side = Side::Server;
    let lock = install(&s, &c);
    assert_eq!(lock.pack.as_ref().unwrap().status, PackStatus::Active);
    assert_eq!(get(&lock, "sodium").status, Status::OtherSide);
    assert_eq!(get(&lock, "iris").status, Status::OtherSide);
    assert_active(&lock, "lithium", "l1");
}

#[test]
fn moving_to_the_other_side_is_a_change() {
    let mut c = catalog(G);
    add(&mut c, "sodium", &[G], &[]);
    let lock = install(&release(&["sodium"]), &c);
    let change = change(&server(&["sodium"]), Some(&lock), &c);
    let kinds: Vec<&ChangeKind> = change.diff.mods.iter().map(|m| &m.kind).collect();
    assert_eq!(kinds, [&ChangeKind::OtherSide]);
}
