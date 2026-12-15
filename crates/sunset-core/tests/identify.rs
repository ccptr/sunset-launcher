// SPDX-License-Identifier: GPL-2.0-or-later
//! The user's own files that Modrinth or CurseForge has, offered to follow
//! their projects there.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use sunset_core::*;
use sunset_types::*;

/// What was asked, each time.
type Asked = Arc<Mutex<Vec<Vec<Identified>>>>;

/// Answers `Track` with `answer`, or drops it unanswered.
fn answering(answer: Option<Tracking>) -> (Asked, impl Fn(&Question) + Send + Sync + 'static) {
    let asked = Asked::default();
    let seen = asked.clone();
    let on = move |q: &Question| match q {
        Question::Track(ask) => {
            seen.lock().unwrap().push(ask.about().clone());
            if let Some(answer) = &answer {
                ask.answer(answer.clone());
            }
        }
        other => panic!("{other:?}"),
    };
    (asked, on)
}

impl Test {
    fn add_answering(
        &self,
        wanted: &[&str],
        answer: Option<Tracking>,
    ) -> (Result<Vec<Added>, AddError>, Vec<Vec<Identified>>) {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        let (asked, on) = answering(answer);
        let job = self.launcher.add(self.id(), wanted, move |event| {
            if let EventKind::Question(q) = event.kind {
                on(&q);
            }
        });
        let result = job.wait().unwrap();
        let asked = asked.lock().unwrap().clone();
        (result, asked)
    }

    fn file(&self, name: &str, bytes: Vec<u8>) -> String {
        let path = self.folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn in_mods(&self, name: &str, bytes: Vec<u8>) {
        let mods = self.instance.game().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join(name), bytes).unwrap();
    }

    fn spec(&self) -> Spec {
        self.instance.spec().unwrap()
    }
}

/// Sodium is on Modrinth, for 26.1.
fn with_sodium() -> Test {
    let t = on_26_1();
    t.changed();
    let mut now = t.fake.now();
    now.add("sodium", 1, "26.1", &[]);
    now.projects.push(Project {
        key: key("sodium"),
        slug: "sodium".into(),
        title: "Sodium".into(),
        kind: Kind::Mod,
    });
    drop(now);
    t
}

fn all(asked: &[Identified]) -> Tracking {
    Tracking::Chosen(asked.iter().map(|i| i.local.clone()).collect())
}

#[test]
fn an_added_file_can_follow_its_project() {
    let t = with_sodium();
    let jar = t.fake.now().jar_of("sodium-1");
    let path = t.file("sodium.jar", jar);
    let local = t.add_answering(&[&path], Some(Tracking::Later)).1[0][0].local.clone();
    assert_eq!(t.spec().mods[1].key, local, "later: it's added as it is");
    assert!(t.spec().mods[1].track);

    let (added, asked) = t.add_answering(&[&path], Some(Tracking::Chosen(vec![local.clone()])));
    let found = &asked[0][0];
    assert_eq!((found.name.as_str(), found.kind), ("sodium.jar", Kind::Mod));
    assert_eq!((&found.project.key, found.version.as_str()), (&key("sodium"), "1.0"));
    let added = &added.unwrap()[0];
    assert_eq!((&added.key, added.title.as_str()), (&key("sodium"), "Sodium"));
    assert_eq!((added.from_file.as_deref(), added.already), (Some("sodium.jar"), false));
    let spec = t.spec();
    assert_eq!(spec.mods.len(), 2);
    assert_eq!((&spec.mods[1].key, &spec.mods[1].file_name), (&key("sodium"), &None));

    t.changed();
    assert_eq!(
        active(&t.lock()),
        pairs(&[("lib", "lib-1"), ("sodium", "sodium-1"), ("zoom", "zoom-1")])
    );
}

#[test]
fn one_kept_as_it_is_isnt_asked_about_until_added_again() {
    let t = with_sodium();
    let jar = t.fake.now().jar_of("sodium-1");
    let path = t.file("sodium.jar", jar);
    let (added, asked) = t.add_answering(&[&path], Some(Tracking::Chosen(Vec::new())));
    assert_eq!(asked.len(), 1);
    assert!(matches!(added.unwrap()[0].key, ModKey::Local(_)));
    assert!(!t.spec().mods[1].track);

    let (asked, on) = answering(None);
    assert!(matches!(t.update_answering(on).0.unwrap().outcome, Outcome::Changed(_)));
    assert!(asked.lock().unwrap().is_empty());

    // Adding it again asks again.
    let (added, asked) = t.add_answering(&[&path], Some(Tracking::Chosen(vec![])));
    assert_eq!(asked.len(), 1);
    assert!(added.unwrap()[0].already);
}

#[test]
fn offline_a_file_is_added_as_it_is() {
    let t = with_sodium();
    let jar = t.fake.now().jar_of("sodium-1");
    let path = t.file("sodium.jar", jar);
    t.fake.now().offline = true;
    let (added, asked) = t.add_answering(&[&path], None);
    assert!(asked.is_empty());
    assert!(matches!(added.unwrap()[0].key, ModKey::Local(_)));
    assert!(t.spec().mods[1].track, "the next update asks");
}

/// A mod on CurseForge, `cf7`, for 26.1, whose jar is put in `mods/`.
fn with_a_curseforge_jar() -> Test {
    let t = with_sodium();
    let mut now = t.fake.now();
    now.add_curseforge(7, 1, "26.1", true, true);
    now.curseforge_project("seven", 7, Kind::Mod);
    let url = now.versions[&ModKey::CurseForge("7".into())][0].file.url.clone().unwrap();
    let jar = now.files[&url].clone();
    drop(now);
    t.in_mods("seven.jar", jar);
    t
}

#[test]
fn a_jar_put_in_mods_is_found_by_its_fingerprint() {
    let t = with_a_curseforge_jar();
    // Unanswered, nothing changes, and it's asked about again.
    let (asked, on) = answering(None);
    assert!(matches!(t.update_answering(on).0.unwrap().outcome, Outcome::Unanswered));
    assert_eq!(asked.lock().unwrap().len(), 1);
    assert!(matches!(t.spec().mods[1].key, ModKey::Local(_)));

    // Later, the update goes on, and it's asked about again.
    let (asked, on) = answering(Some(Tracking::Later));
    assert!(matches!(t.update_answering(on).0.unwrap().outcome, Outcome::Changed(_)));
    let found = asked.lock().unwrap()[0].clone();
    assert_eq!(found.len(), 1);
    let cf = ModKey::CurseForge("7".into());
    assert_eq!((found[0].name.as_str(), &found[0].project.key), ("seven.jar", &cf));
    assert_eq!(found[0].project.title, "The seven");

    let (_, on) = answering(Some(all(&found)));
    t.update_answering(on).0.unwrap();
    let spec = t.spec();
    assert_eq!(spec.mods[1].key, cf);
    assert!(t.lock().mods.iter().any(|m| m.key == cf && m.status == Status::Active));
}

#[test]
fn without_a_key_curseforge_isnt_asked() {
    let t = with_a_curseforge_jar();
    t.fake.now().no_curseforge = true;
    let (asked, on) = answering(None);
    assert!(matches!(t.update_answering(on).0.unwrap().outcome, Outcome::Changed(_)));
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn a_jar_of_a_project_the_instance_follows_isnt_offered() {
    let t = with_sodium();
    t.fake.now().add("zoom", 2, "26.1", &["lib"]);
    let jar = t.fake.now().jar_of("zoom-2");
    t.in_mods("zoom-newer.jar", jar);
    let (asked, on) = answering(None);
    t.update_answering(on).0.unwrap();
    assert!(asked.lock().unwrap().is_empty());
}
