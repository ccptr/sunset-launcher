// SPDX-License-Identifier: GPL-2.0-or-later
//! Adding projects from Modrinth to `instance.toml`.

mod common;

use common::*;
use sunset_core::*;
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
fn curseforge_projects_are_added_by_id_slug_or_page() {
    let t = Test::new(&[]);
    platforms(&t);
    let mut now = t.fake.now();
    now.curseforge_project("sodium", 394468, Kind::Mod);
    now.curseforge_project("fresh", 12, Kind::ResourcePack);
    now.curseforge_project("complementary", 13, Kind::ShaderPack);
    now.curseforge_project("atm", 14, Kind::Modpack);
    drop(now);
    let added = t
        .add(&[
            "cf:394468",
            "https://www.curseforge.com/minecraft/texture-packs/fresh",
            "curseforge:complementary",
            "mr:BSL",
        ])
        .unwrap();
    assert_eq!(added.len(), 4);
    let spec = t.spec();
    assert_eq!(keys(&spec.mods), ["curseforge:394468"]);
    assert_eq!(keys(&spec.resource_packs), ["curseforge:12"]);
    assert_eq!(keys(&spec.shader_packs), ["curseforge:13", "modrinth:BSL"]);
    // A slug is only unique for its kind, which can be said.
    let error = t.add(&["https://www.curseforge.com/minecraft/mc-mods/fresh"]).unwrap_err();
    assert!(matches!(error, AddError::NotFound(_)), "{error:?}");
    assert!(matches!(t.add(&["cf:m:fresh"]), Err(AddError::NotFound(_))));
    assert!(t.add(&["cf:rp:fresh", "cf:rp:12"]).unwrap().iter().all(|a| a.already));
    assert!(matches!(t.add(&["cf:m:12"]), Err(AddError::NotFound(_))));
    // A modpack is added as one, and runs on what its newest version does.
    t.fake.now().add_curseforge_pack(14, 1, "1.21", &[], &[]);
    let added = t.add(&["cf:atm"]).unwrap();
    assert_eq!((added[0].content, added[0].follows), (Content::Pack, true));
    assert_eq!(t.spec().pack.unwrap().key, ModKey::CurseForge("14".into()));
    let mut spec = t.spec();
    (spec.name, spec.loader, spec.pack) = ("Packed".into(), None, None);
    let made = t.launcher.create(spec, Some("cf:mp:atm".into()), None, |_| {});
    let pack = made.wait().unwrap().unwrap().pack.unwrap();
    assert_eq!((pack.key, pack.loader), (ModKey::CurseForge("14".into()), Some(Loader::Fabric)));

    t.fake.now().no_curseforge = true;
    let Err(AddError::NoKey(settings)) = t.add(&["cf:394468"]) else { panic!() };
    assert_eq!(settings, t.launcher.dirs().settings());
    // Modrinth works regardless.
    assert!(t.add(&["sodium"]).is_ok());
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
    // It has no versions.
    assert!(matches!(t.add(&["sodium", "fabulously"]), Err(AddError::NoPackVersions { .. })));
    assert!(matches!(t.add(&["sodium", "plugin"]), Err(AddError::Unsupported { .. })));
    assert!(matches!(t.add(&["curseforge:394468"]), Err(AddError::NotFound(_))));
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
fn a_server_has_no_resource_or_shader_packs() {
    let t = Test::new(&[]);
    platforms(&t);
    t.instance
        .claim(t.launcher.store())
        .unwrap()
        .edit(|spec| spec.game.side = Side::Server)
        .unwrap();
    for pack in ["fresh", "bsl"] {
        let error = t.add(&["sodium", pack]);
        assert!(matches!(error, Err(AddError::ServerContent { .. })), "{error:?}");
    }
    t.add(&["sodium"]).unwrap();
    let spec = t.spec();
    assert_eq!(keys(&spec.mods), ["modrinth:SODIUM"]);
    assert!(spec.resource_packs.is_empty() && spec.shader_packs.is_empty());
}

#[test]
fn offline_nothing_is_added() {
    let t = Test::new(&[]);
    platforms(&t);
    t.fake.now().offline = true;
    assert!(matches!(t.add(&["sodium"]), Err(AddError::Net(_))));
    assert!(t.spec().mods.is_empty());
}

fn with_packs(t: &Test) {
    platforms(t);
    let mut now = t.fake.now();
    now.project("other", Kind::Modpack);
    now.add_pack_file("FABULOUSLY", 1, "1.21", Vec::new());
    now.add_pack_file("OTHER", 1, "1.21", Vec::new());
}

#[test]
fn a_pack_is_followed() {
    let t = Test::new(&[]);
    with_packs(&t);
    let added = t.add(&["https://modrinth.com/modpack/fabulously"]).unwrap();
    assert_eq!(added.len(), 1);
    let added = &added[0];
    assert_eq!((added.content, added.already, added.follows), (Content::Pack, false, true));
    // It has Fabric already.
    assert_eq!(added.loader, None);
    let spec = t.spec();
    assert_eq!(spec.pack.unwrap().key, key("FABULOUSLY"));
    assert_eq!(spec.game.policy, GamePolicy::FollowPack);
    // Again, nothing changes.
    let again = t.add(&["fabulously"]).unwrap();
    assert!(again[0].already);
}

#[test]
fn a_pinned_game_version_stays() {
    let t = Test::new(&[]);
    with_packs(&t);
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim
        .edit(|spec| {
            spec.game.policy = GamePolicy::Exact;
            spec.game.version = Some("1.21".into());
        })
        .unwrap();
    drop(claim);
    let added = t.add(&["fabulously"]).unwrap();
    assert!(!added[0].follows);
    assert_eq!(t.spec().game.policy, GamePolicy::Exact);
}

#[test]
fn a_pack_gives_a_vanilla_instance_its_loader() {
    let t = Test::new(&[]);
    with_packs(&t);
    t.instance.claim(t.launcher.store()).unwrap().edit(|spec| spec.loader = None).unwrap();
    let added = t.add(&["fabulously"]).unwrap();
    assert_eq!(added[0].loader, Some(Loader::Fabric));
    let loader = t.spec().loader.unwrap();
    assert_eq!((loader.kind, loader.policy), (Loader::Fabric, LoaderPolicy::Latest));
}

#[test]
fn an_instance_has_one_pack_at_most() {
    let t = Test::new(&[]);
    with_packs(&t);
    let error = t.add(&["fabulously", "other"]).unwrap_err();
    assert!(matches!(error, AddError::TwoPacks(..)), "{error:?}");
    assert!(t.spec().pack.is_none());
    t.add(&["fabulously"]).unwrap();
    let error = t.add(&["sodium", "other"]).unwrap_err();
    assert!(matches!(&error, AddError::OtherPack { has } if *has == key("FABULOUSLY")));
    assert!(t.spec().mods.is_empty());
}

#[test]
fn instances_are_made_with_their_pack() {
    let t = Test::new(&[]);
    with_packs(&t);
    let mut spec = t.spec();
    spec.name = "Packed".into();
    spec.loader = None;
    let made = t.launcher.create(spec.clone(), Some("fabulously".into()), None, |_| {});
    let made = made.wait().unwrap().unwrap();
    let pack = made.pack.unwrap();
    assert_eq!((pack.loader, pack.follows), (Some(Loader::Fabric), true));
    let instance = t.launcher.instances().get(&made.id).unwrap();
    let made_spec = instance.spec().unwrap();
    assert_eq!(made_spec.pack.unwrap().key, key("FABULOUSLY"));
    assert_eq!(made_spec.game.policy, GamePolicy::FollowPack);

    // A mod isn't a pack, and nothing is made.
    spec.name = "Not packed".into();
    let error = t.launcher.create(spec, Some("sodium".into()), None, |_| {}).wait().unwrap();
    assert!(matches!(error, Err(AddError::NotAPack { .. })), "{error:?}");
    assert_eq!(t.launcher.instances().list().unwrap().len(), 2);
}

#[test]
fn a_server_is_made_once_its_eula_is_accepted() {
    let t = Test::new(&[]);
    let mut spec = t.spec();
    spec.name = "Server".into();
    spec.game.side = Side::Server;
    let make = |answer: Option<bool>| {
        let on_event = move |event: Event| {
            if let EventKind::Question(Question::Eula(ask)) = event.kind {
                assert_eq!(ask.about(), EULA);
                if let Some(answer) = answer {
                    ask.answer(answer);
                }
            }
        };
        t.launcher.create(spec.clone(), None, None, on_event).wait().unwrap()
    };
    for answer in [Some(false), None] {
        let error = make(answer);
        assert!(matches!(error, Err(AddError::Eula)), "{answer:?}: {error:?}");
        assert_eq!(t.launcher.instances().list().unwrap().len(), 1, "nothing is made");
    }
    let made = make(Some(true)).unwrap();
    let eula = std::fs::read_to_string(made.folder.join("game/eula.txt")).unwrap();
    assert!(eula.ends_with("\neula=true\n") && eula.contains(EULA), "{eula}");

    // A client isn't asked.
    let mut spec = t.spec();
    spec.name = "Client".into();
    let made = t.launcher.create(spec, None, None, |event: Event| {
        assert!(!matches!(event.kind, EventKind::Question(_)), "{event:?}");
    });
    let made = made.wait().unwrap().unwrap();
    assert!(!made.folder.join("game/eula.txt").exists());
}

#[test]
fn a_server_is_made_in_a_folder_of_its_own() {
    let t = Test::new(&[]);
    let accept = |event: Event| {
        if let EventKind::Question(Question::Eula(ask)) = event.kind {
            ask.answer(true);
        }
    };
    let folder = t.folder.join("my server");
    let error = t.launcher.create(t.spec(), None, Some(folder.clone()), accept).wait().unwrap();
    assert!(matches!(error, Err(AddError::PortableClient)), "{error:?}");
    assert!(!folder.exists());

    let mut spec = t.spec();
    spec.game.side = Side::Server;
    let made = t.launcher.create(spec, None, Some(folder.clone()), accept).wait().unwrap();
    let made = made.unwrap();
    let id = sunset_instance::InstanceId::portable(&folder).unwrap();
    let real = id.folder().unwrap();
    assert_eq!((made.folder.as_path(), &made.id), (real, &id));
    assert!(std::fs::read_to_string(folder.join("eula.txt")).unwrap().ends_with("eula=true\n"));
    assert!(folder.join("sunset/instance.toml").is_file());
    let instance = t.launcher.instances().get(&made.id).unwrap();
    assert_eq!(instance.spec().unwrap().game.side, Side::Server);
    assert_eq!(t.launcher.instances().list().unwrap().len(), 1, "it isn't in the data folder");
}

/// A zip with these files in it, empty.
fn zip_with(names: &[&str]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in names {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(b"{}").unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn local_files_are_added_by_their_paths() {
    let t = on_26_1();
    t.changed();
    let file = |name: &str, bytes: Vec<u8>| {
        let path = t.folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let mine = file("mine-1.jar", jar("mine", "1.0", &[]));
    let resource = file("Pack.ZIP", zip_with(&["pack.mcmeta", "assets/x.png"]));
    let shader = file("shady.zip", zip_with(&["shaders/final.fsh"]));
    let added = t.add(&[&mine, &resource, &shader]).unwrap();
    let said: Vec<_> = added.iter().map(|a| (a.title.as_str(), a.content, a.already)).collect();
    assert_eq!(
        said,
        [
            ("mine-1.jar", Content::Mod, false),
            ("Pack.ZIP", Content::ResourcePack, false),
            ("shady.zip", Content::ShaderPack, false),
        ]
    );
    let spec = t.spec();
    let local = &spec.mods[1];
    assert!(matches!(local.key, ModKey::Local(_)) && local.key == added[0].key);
    assert_eq!(local.file_name.as_ref().unwrap().as_str(), "mine-1.jar");
    assert_eq!(spec.resource_packs[0].file_name.as_ref().unwrap().as_str(), "Pack.ZIP");
    let ModKey::Local(hash) = &local.key else { unreachable!() };
    assert!(t.launcher.store().path(hash).is_file(), "it's in the store");
    // Again, it's there already.
    assert!(t.add(&[&mine]).unwrap()[0].already);

    t.changed();
    let installed = t.lock();
    let mine_locked = installed.mods.iter().find(|m| m.key == added[0].key).unwrap();
    assert_eq!(mine_locked.status, Status::Active);
    t.instance.claim(t.launcher.store()).unwrap().assemble(t.launcher.store()).unwrap();
    assert!(t.instance.game().join("mods/mine-1.jar").is_file());
    assert!(t.instance.game().join("resourcepacks/Pack.ZIP").is_file());

    // A newer jar of the same mod takes the old one's place, with its settings.
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|s| s.mods[1].droppable = Droppable::No).unwrap();
    drop(claim);
    let newer = file("mine-2.jar", jar("mine", "2.0", &[]));
    let added = t.add(&[&newer]).unwrap();
    assert_eq!(added[0].replaces.as_deref(), Some("mine-1.jar"));
    let spec = t.spec();
    assert_eq!(spec.mods.len(), 2);
    assert_eq!(spec.mods[1].key, added[0].key);
    assert_eq!(spec.mods[1].file_name.as_ref().unwrap().as_str(), "mine-2.jar");
    assert_eq!(spec.mods[1].droppable, Droppable::No);
}

#[test]
fn a_local_file_has_to_be_something_the_launcher_knows() {
    let t = on_26_1();
    t.changed();
    let file = |name: &str, bytes: Vec<u8>| {
        let path = t.folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let zoom = file("zoom-mine.jar", jar("zoom", "9.0", &[]));
    let error = t.add(&[&zoom]).unwrap_err();
    assert!(matches!(&error, AddError::SameMod { has, .. } if has == "zoom-1.jar"), "{error:?}");
    let plain = file("plain.jar", zip_with(&["a.class"]));
    assert!(matches!(t.add(&[&plain]), Err(AddError::NotAMod { .. })));
    let other = file("other.zip", zip_with(&["readme.txt"]));
    assert!(matches!(t.add(&[&other]), Err(AddError::UnknownFile { .. })));
    let text = file("notes", b"hi".to_vec());
    assert!(matches!(t.add(&[&text]), Err(AddError::UnknownFile { .. })));
    let broken = file("broken.zip", b"not a zip".to_vec());
    assert!(matches!(t.add(&[&broken]), Err(AddError::Unreadable { .. })));
    let missing = t.folder.join("missing.jar");
    let error = t.add(&[missing.to_str().unwrap()]).unwrap_err();
    assert!(matches!(error, AddError::File { .. }), "{error:?}");
    assert_eq!(t.spec().mods.len(), 1, "nothing was added");

    // A mod, with no loader.
    let claim = t.instance.claim(t.launcher.store()).unwrap();
    claim.edit(|s| s.loader = None).unwrap();
    drop(claim);
    let mine = file("mine.jar", jar("mine", "1.0", &[]));
    assert!(matches!(t.add(&[&mine]), Err(AddError::NoLoader { .. })));
}
