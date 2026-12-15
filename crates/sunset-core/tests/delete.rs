// SPDX-License-Identifier: GPL-2.0-or-later
//! Deleting instances.

mod common;

use common::*;

#[test]
fn an_instance_goes_and_the_store_keeps_its_files() {
    let t = on_26_1();
    t.changed();
    t.world("a");
    let jar = t.lock().mods.iter().find_map(|m| m.file).unwrap();
    let job = t.launcher.delete(t.id(), |_| {});
    assert_eq!(job.wait().unwrap().unwrap(), Vec::<std::path::PathBuf>::new());
    assert!(!t.instance.folder().exists());
    assert!(t.launcher.instances().list().unwrap().is_empty());
    assert!(t.launcher.store().path(&jar).is_file());
    let again = t.launcher.delete(t.id(), |_| {}).wait().unwrap();
    assert!(matches!(again, Err(sunset_instance::Error::Missing(_))), "{again:?}");
}
