// SPDX-License-Identifier: GPL-2.0-or-later
//! Hand-built catalogs.
#![allow(dead_code)]

use jiff::{Timestamp, ToSpan};
use sunset_resolve::*;
use sunset_types::*;

pub fn key(id: &str) -> ModKey {
    ModKey::Modrinth(id.to_owned())
}

pub fn day(n: i64) -> Timestamp {
    Timestamp::UNIX_EPOCH + (n * 24).hours()
}

/// Newest first; anything with a dash is a snapshot.
pub fn catalog(games: &[&str]) -> Snapshot {
    let mut c = Snapshot::default();
    for id in games {
        c.games.push(GameVersion {
            id: (*id).into(),
            kind: match id.contains('-') {
                true => VersionKind::Snapshot,
                false => VersionKind::Release,
            },
            april_fools: id.contains("potato"),
            data_version: None,
            fabric_id: None,
            released: None,
        });
        c.loaders.insert(
            (Loader::Fabric, (*id).into()),
            vec![LoaderVersion { version: "0.18.1".into(), stable: true }],
        );
    }
    c
}

pub fn no_fabric(c: &mut Snapshot, game: &str) {
    c.loaders.remove(&(Loader::Fabric, game.into()));
}

pub const CLIENT: Sides = Sides { client: Support::Required, server: Support::Unsupported };
pub const BOTH: Sides = Sides { client: Support::Optional, server: Support::Optional };

pub fn version(id: &str, published: i64, games: &[&str], sides: Sides) -> ModVersion {
    ModVersion {
        id: id.into(),
        number: id.to_owned(),
        channel: Channel::Release,
        published: day(published),
        game_versions: games.iter().map(|g| (*g).into()).collect(),
        loaders: vec![Loader::Fabric],
        requires: Vec::new(),
        sides,
        // Made up, but each its own.
        file: Some(FileHash::from_bytes(std::array::from_fn(|i| {
            id.as_bytes().get(i).copied().unwrap_or_default()
        }))),
        file_name: Some(format!("{id}.jar").parse().unwrap()),
        manual_download: false,
        jar: Jar::NoMetadata,
    }
}

pub fn jar(id: &str, version: &str, depends: &[(&str, &str)]) -> Jar {
    Jar::Read(JarMeta {
        id: id.to_owned(),
        version: version.to_owned(),
        environment: Environment::Any,
        provides: Vec::new(),
        depends: depends
            .iter()
            .map(|(id, p)| JarDep { id: (*id).to_owned(), versions: p.parse().unwrap() })
            .collect(),
        breaks: Vec::new(),
    })
}

/// Adds a client-only mod with one version per entry of `games`, numbered
/// from 1, oldest first. Its mod id is its key.
pub fn add(c: &mut Snapshot, id: &str, games: &[&[&str]], requires: &[&str]) {
    add_with(c, id, games, requires, CLIENT);
}

pub fn add_with(c: &mut Snapshot, id: &str, games: &[&[&str]], requires: &[&str], sides: Sides) {
    let list = c.mods.entry(key(id)).or_default();
    for (i, games) in games.iter().enumerate() {
        let n = i as i64 + 1;
        list.push(ModVersion {
            requires: requires.iter().map(|r| key(r)).collect(),
            jar: jar(
                id,
                &format!("{n}.0"),
                &requires.iter().map(|r| (*r, "*")).collect::<Vec<_>>(),
            ),
            ..version(&format!("{id}-{n}"), n, games, sides)
        });
    }
}

/// A pack version for `games`, whose file names the first of them (or a
/// version no catalog has).
pub fn pack(
    id: &str,
    number: &str,
    published: i64,
    games: &[&str],
    mods: &[&ModVersion],
) -> PackVersion {
    PackVersion {
        id: id.into(),
        number: number.to_owned(),
        channel: Channel::Release,
        published: day(published),
        game_versions: games.iter().map(|g| (*g).into()).collect(),
        loaders: vec![Loader::Fabric],
        manual_download: false,
        contents: Some(PackContents {
            game: games.first().copied().unwrap_or("none").into(),
            loader: Some(PackLoader { kind: Loader::Fabric, version: "0.18.1".into() }),
            mods: mods
                .iter()
                .map(|v| PackMod {
                    key: key(v.jar.meta().map_or("?", |j| &j.id)),
                    version: (*v).clone(),
                })
                .collect(),
            files: Vec::new(),
        }),
    }
}

pub fn spec(policy: GamePolicy, mods: &[&str]) -> Spec {
    Spec {
        name: "Test".into(),
        account: None,
        game: GameSpec {
            runtime: "java".into(),
            side: Side::Client,
            policy,
            version: None,
            april_fools: false,
            standalone: false,
        },
        loader: Some(LoaderSpec {
            kind: Loader::Fabric,
            policy: LoaderPolicy::Latest,
            version: None,
        }),
        pack: None,
        mods: mods.iter().map(|m| ModSpec::new(key(m))).collect(),
        resource_packs: Vec::new(),
        shader_packs: Vec::new(),
        java: JavaSpec::default(),
        updates: UpdateSpec::default(),
        backups: BackupSpec::default(),
    }
}

pub fn release(mods: &[&str]) -> Spec {
    spec(GamePolicy::LatestRelease, mods)
}

pub fn pack_spec(policy: PackPolicy) -> PackSpec {
    PackSpec {
        key: key("pack"),
        policy,
        version: None,
        droppable: Droppable::Auto,
        disabled: Vec::new(),
        enabled: Vec::new(),
    }
}

#[track_caller]
pub fn change(spec: &Spec, lock: Option<&Lock>, c: &Snapshot) -> Change {
    match resolve(spec, lock, c) {
        Plan::Change(change) => {
            // Resolving again from the result must not want anything else.
            let again = resolve(spec, Some(&change.lock), c);
            assert!(matches!(again, Plan::UpToDate { .. }), "not stable: {again:#?}");
            *change
        }
        other => panic!("expected a change, got {other:#?}"),
    }
}

#[track_caller]
pub fn install(spec: &Spec, c: &Snapshot) -> Lock {
    change(spec, None, c).lock
}

#[track_caller]
pub fn blocked(spec: &Spec, lock: Option<&Lock>, c: &Snapshot) -> Vec<Blocker> {
    match resolve(spec, lock, c) {
        Plan::Blocked(b) => b,
        other => panic!("expected blocked, got {other:#?}"),
    }
}

#[track_caller]
pub fn up_to_date(spec: &Spec, lock: &Lock, c: &Snapshot) -> Vec<Blocker> {
    match resolve(spec, Some(lock), c) {
        Plan::UpToDate { passed_over } => passed_over,
        other => panic!("expected up to date, got {other:#?}"),
    }
}

#[track_caller]
pub fn get<'a>(lock: &'a Lock, id: &str) -> &'a LockedMod {
    let found = lock.mods.iter().filter(|m| m.key == key(id)).collect::<Vec<_>>();
    assert_eq!(found.len(), 1, "{id}: {found:#?}");
    found[0]
}

pub fn in_group<'a>(lock: &'a Lock, group: Group, id: &str) -> Option<&'a LockedMod> {
    lock.mods.iter().find(|m| m.group == group && m.key == key(id))
}

#[track_caller]
pub fn assert_active(lock: &Lock, id: &str, version: &str) {
    let m = get(lock, id);
    assert_eq!((m.status, m.version_id.as_ref()), (Status::Active, Some(&version.into())), "{id}");
}

#[track_caller]
pub fn assert_suspended(lock: &Lock, id: &str, reason: Reason) {
    let m = get(lock, id);
    assert_eq!((m.status, m.reason.as_ref()), (Status::Suspended, Some(&reason)), "{id}");
}

pub fn no_version(game: &str) -> Reason {
    Reason::NoVersionFor(game.into())
}

/// The game version of each blocker and what it's about.
pub fn summary(blockers: &[Blocker]) -> Vec<(String, String)> {
    blockers
        .iter()
        .map(|b| (b.game.as_ref().map_or("-".into(), |g| g.to_string()), b.why.to_string()))
        .collect()
}
