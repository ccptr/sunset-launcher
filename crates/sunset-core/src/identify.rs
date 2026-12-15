// SPDX-License-Identifier: GPL-2.0-or-later
//! Finding the user's own files on Modrinth and CurseForge, so that they can
//! follow their projects there instead of staying as they are: Modrinth by
//! SHA-512, then CurseForge by fingerprint for what Modrinth doesn't know.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;

use sunset_store::Store;
use sunset_types::{FileHash, ModKey, ModSpec, Spec};

use crate::{Kind, Launcher, Project, Remote};

/// A file of the user's that a platform has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identified {
    /// Its key in `instance.toml` now, `local:` and its hash.
    pub local: ModKey,
    /// What it's called.
    pub name: String,
    /// What it is, which is where it goes: a mod, a resource pack or a shader
    /// pack.
    pub kind: Kind,
    /// The project it would follow.
    pub project: Project,
    /// The platform's name for the version it is.
    pub version: String,
}

/// The answer to [`Question::Track`](crate::Question::Track).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tracking {
    /// These, by their `local` keys, follow their projects from now on. The
    /// others stay as they are, and aren't asked about again.
    Chosen(Vec<ModKey>),
    /// They all stay as they are for now, and are asked about again.
    Later,
}

/// A local file in a spec, to be looked up.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub key: ModKey,
    pub name: String,
    pub kind: Kind,
}

/// Fingerprints are worked out once for each file in the store.
const FINGERPRINTS: &str = "curseforge-fingerprints";
const FINGERPRINT_FORMAT: u32 = 1;

/// The spec's local files that the user hasn't chosen to keep as they are.
pub(crate) fn candidates(spec: &Spec) -> Vec<Candidate> {
    let lists = [
        (&spec.mods, Kind::Mod),
        (&spec.resource_packs, Kind::ResourcePack),
        (&spec.shader_packs, Kind::ShaderPack),
    ];
    let mut found = Vec::new();
    for (list, kind) in lists {
        for m in list.iter().filter(|m| m.track && matches!(m.key, ModKey::Local(_))) {
            found.push(Candidate { key: m.key.clone(), name: name(m), kind });
        }
    }
    found
}

fn name(m: &ModSpec) -> String {
    m.file_name.as_ref().map_or_else(|| m.key.to_string(), |f| f.to_string())
}

/// Those of `files` that a platform has, as a project of the kind each is,
/// and that `spec` doesn't have from that platform already. Each project is
/// offered once.
pub(crate) fn identify(
    launcher: &Launcher,
    spec: &Spec,
    files: &[Candidate],
) -> Result<Vec<Identified>, sunset_net::Error> {
    let hash = |c: &Candidate| match &c.key {
        ModKey::Local(hash) => Some(**hash),
        _ => None,
    };
    let hashes: Vec<FileHash> = files.iter().filter_map(hash).collect();
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let sources = launcher.sources();
    let mut found: BTreeMap<FileHash, Remote> = sources.versions_by_hash(&hashes)?;
    if sources.curseforge() {
        let store = launcher.store();
        let rest: Vec<(FileHash, u32)> = hashes
            .iter()
            .filter(|h| !found.contains_key(h))
            .filter_map(|h| Some((*h, fingerprint(store, h)?)))
            .collect();
        if !rest.is_empty() {
            let prints: Vec<u32> = rest.iter().map(|(_, f)| *f).collect();
            let mut by_print = sources.versions_by_fingerprint(&prints)?;
            for (hash, print) in rest {
                if let Some(remote) = by_print.remove(&print) {
                    found.insert(hash, remote);
                }
            }
        }
    }
    let mut projects: BTreeMap<ModKey, Option<Project>> = BTreeMap::new();
    let mut identified: Vec<Identified> = Vec::new();
    for file in files {
        let Some(remote) = hash(file).and_then(|h| found.remove(&h)) else { continue };
        let offered = identified.iter().any(|i| i.project.key == remote.key);
        if offered || has(spec, &remote.key) {
            continue;
        }
        if !projects.contains_key(&remote.key) {
            let project = sources.project(&remote.key)?;
            projects.insert(remote.key.clone(), project);
        }
        let Some(Some(project)) = projects.get(&remote.key) else { continue };
        if project.kind != file.kind {
            continue;
        }
        let version = match remote.version.number.is_empty() {
            true => remote.file.name.to_string(),
            false => remote.version.number.clone(),
        };
        // The version's own key, where a project's slug might do too.
        let project = Project { key: remote.key, ..project.clone() };
        identified.push(Identified {
            local: file.key.clone(),
            name: file.name.clone(),
            kind: file.kind,
            project,
            version,
        });
    }
    Ok(identified)
}

/// A file in the store's CurseForge fingerprint. `None` if it can't be read:
/// then it isn't looked up there.
fn fingerprint(store: &Store, hash: &FileHash) -> Option<u32> {
    if let Some(kept) = store.derived(FINGERPRINTS, hash, FINGERPRINT_FORMAT) {
        return Some(kept);
    }
    let file = File::open(store.path(hash)).ok()?;
    let fingerprint = sunset_curseforge::fingerprint(BufReader::new(file)).ok()?;
    store.keep_derived(FINGERPRINTS, hash, FINGERPRINT_FORMAT, &fingerprint);
    Some(fingerprint)
}

fn has(spec: &Spec, key: &ModKey) -> bool {
    let lists = [&spec.mods, &spec.resource_packs, &spec.shader_packs];
    lists.iter().any(|list| list.iter().any(|m| m.key == *key))
}

/// Makes the answer about `found` so in `spec`. A file that follows its
/// project keeps the settings it had.
pub(crate) fn apply(spec: &mut Spec, found: &[Identified], answer: &Tracking) {
    let Tracking::Chosen(chosen) = answer else { return };
    for file in found {
        let follows = chosen.contains(&file.local);
        for list in [&mut spec.mods, &mut spec.resource_packs, &mut spec.shader_packs] {
            let Some(at) = list.iter().position(|m| m.key == file.local) else { continue };
            if !follows {
                list[at].track = false;
            } else if list.iter().any(|m| m.key == file.project.key) {
                list.remove(at);
            } else {
                let m = &mut list[at];
                m.key = file.project.key.clone();
                m.file_name = None;
                m.version = None;
                m.track = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use sunset_types::{BackupSpec, Droppable, GamePolicy, GameSpec, JavaSpec, Side, UpdateSpec};

    use super::*;

    fn local(n: u8) -> ModKey {
        ModKey::Local(Box::new(FileHash::from_bytes([n; 64])))
    }

    fn found(n: u8, project: &str) -> Identified {
        Identified {
            local: local(n),
            name: format!("{n}.jar"),
            kind: Kind::Mod,
            project: Project {
                key: ModKey::Modrinth(project.into()),
                slug: project.into(),
                title: project.into(),
                kind: Kind::Mod,
            },
            version: "1.0".into(),
        }
    }

    fn spec(mods: Vec<ModSpec>) -> Spec {
        Spec {
            name: "a".into(),
            account: None,
            game: GameSpec {
                runtime: "java".into(),
                side: Side::Client,
                policy: GamePolicy::LatestRelease,
                version: None,
                april_fools: false,
                standalone: false,
            },
            loader: None,
            pack: None,
            mods,
            resource_packs: Vec::new(),
            shader_packs: Vec::new(),
            java: JavaSpec::default(),
            updates: UpdateSpec::default(),
            backups: BackupSpec::default(),
        }
    }

    #[test]
    fn chosen_ones_follow_with_their_settings() {
        let pinned = ModSpec {
            file_name: Some("1.jar".parse().unwrap()),
            droppable: Droppable::No,
            enabled: false,
            ..ModSpec::new(local(1))
        };
        let mut s = spec(vec![pinned, ModSpec::new(local(2)), ModSpec::new(local(3))]);
        let found = [found(1, "a"), found(2, "b")];
        apply(&mut s, &found, &Tracking::Chosen(vec![local(1)]));
        let a = &s.mods[0];
        assert_eq!((&a.key, &a.file_name), (&ModKey::Modrinth("a".into()), &None));
        assert_eq!((a.droppable, a.enabled, a.track), (Droppable::No, false, true));
        assert_eq!((&s.mods[1].key, s.mods[1].track), (&local(2), false));
        assert_eq!((&s.mods[2].key, s.mods[2].track), (&local(3), true), "not asked about");
    }

    #[test]
    fn later_changes_nothing() {
        let mut s = spec(vec![ModSpec::new(local(1))]);
        let before = s.clone();
        apply(&mut s, &[found(1, "a")], &Tracking::Later);
        assert_eq!(s, before);
    }

    #[test]
    fn one_the_spec_follows_already_goes() {
        let mut s = spec(vec![ModSpec::new(ModKey::Modrinth("a".into())), ModSpec::new(local(1))]);
        apply(&mut s, &[found(1, "a")], &Tracking::Chosen(vec![local(1)]));
        assert_eq!(s.mods, [ModSpec::new(ModKey::Modrinth("a".into()))]);
    }

    #[test]
    fn those_kept_aren_t_candidates() {
        let kept = ModSpec { track: false, ..ModSpec::new(local(2)) };
        let named = ModSpec { file_name: Some("x.jar".parse().unwrap()), ..ModSpec::new(local(1)) };
        let mut s = spec(vec![named, kept, ModSpec::new(ModKey::Modrinth("a".into()))]);
        s.shader_packs = vec![ModSpec::new(local(3))];
        let c = candidates(&s);
        let got: Vec<(&ModKey, &str, Kind)> =
            c.iter().map(|c| (&c.key, c.name.as_str(), c.kind)).collect();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (&local(1), "x.jar", Kind::Mod));
        assert_eq!((got[1].0, got[1].2), (&local(3), Kind::ShaderPack));
    }
}
