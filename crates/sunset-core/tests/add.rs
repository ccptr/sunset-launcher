// SPDX-License-Identifier: GPL-2.0-or-later
//! Adding projects from Modrinth to `instance.toml`.

mod common;

use common::*;
use sunset_core::*;
use sunset_modrinth::Kind;
use sunset_types::*;

impl Test {
    fn add(&self, wanted: &[&str]) -> Result<Vec<Added>, AddError> {
        let wanted = wanted.iter().map(|w| w.to_string()).collect();
        self.launcher.add(self.id(), wanted, |_| {}).wait().unwrap()
    }

    fn spec(&self) -> Spec {
        self.instance.spec().unwrap()
    }
}

fn keys(list: &[ModSpec]) -> Vec<String> {
    list.iter().map(|m| m.key.to_string()).collect()
}

fn platforms(t: &Test) {
    let mut now = t.fake.now();
    now.project("sodium", Kind::Mod);
    now.project("fresh", Kind::ResourcePack);
    now.project("bsl", Kind::ShaderPack);
    now.project("fabulously", Kind::Modpack);
    now.project("plugin", Kind::Other);
}

#[test]
fn each_goes_where_it_belongs() {
    let t = Test::new(&[]);
    platforms(&t);
    let added =
        t.add(&["sodium", "https://modrinth.com/resourcepack/fresh", "modrinth:BSL"]).unwrap();
    let content: Vec<_> = added.iter().map(|a| (a.title.as_str(), a.content, a.already)).collect();
    assert_eq!(
        content,
        [
            ("The sodium", Content::Mod, false),
            ("The fresh", Content::ResourcePack, false),
            ("The bsl", Content::ShaderPack, false),
        ]
    );
    let spec = t.spec();
    assert_eq!(keys(&spec.mods), ["modrinth:SODIUM"]);
    assert_eq!(keys(&spec.resource_packs), ["modrinth:FRESH"]);
    assert_eq!(keys(&spec.shader_packs), ["modrinth:BSL"]);
}

#[test]
fn what_is_there_already_stays_as_it_is() {
    let t = Test::new(&["SODIUM"]);
    platforms(&t);
    let before = std::fs::read_to_string(t.instance.folder().join("instance.toml")).unwrap();
    let added = t.add(&["sodium", "SODIUM"]).unwrap();
    assert_eq!(added.len(), 1);
    assert!(added[0].already);
    let after = std::fs::read_to_string(t.instance.folder().join("instance.toml")).unwrap();
    assert_eq!(before, after);
}

#[test]
fn if_one_cant_be_added_none_are() {
    let t = Test::new(&[]);
    platforms(&t);
    let error = t.add(&["sodium", "nothing"]).unwrap_err();
    assert!(matches!(&error, AddError::NotFound(q) if q == "nothing"), "{error:?}");
    assert!(matches!(t.add(&["sodium", "fabulously"]), Err(AddError::NotYet(_))));
    assert!(matches!(t.add(&["sodium", "plugin"]), Err(AddError::Unsupported { .. })));
    assert!(matches!(t.add(&["curseforge:394468"]), Err(AddError::NotYet(_))));
    assert!(t.spec().mods.is_empty());
}

#[test]
fn mods_need_a_loader() {
    let t = Test::new(&[]);
    platforms(&t);
    t.instance.claim(t.launcher.store()).unwrap().edit(|spec| spec.loader = None).unwrap();
    assert!(matches!(t.add(&["sodium"]), Err(AddError::NoLoader { .. })));
    t.add(&["fresh"]).unwrap();
    assert_eq!(keys(&t.spec().resource_packs), ["modrinth:FRESH"]);
}

#[test]
fn offline_nothing_is_added() {
    let t = Test::new(&[]);
    platforms(&t);
    t.fake.now().offline = true;
    assert!(matches!(t.add(&["sodium"]), Err(AddError::Net(_))));
    assert!(t.spec().mods.is_empty());
}
