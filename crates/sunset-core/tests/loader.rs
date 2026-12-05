// SPDX-License-Identifier: GPL-2.0-or-later
//! Giving an instance a loader, changing it, or taking it away.

mod common;

use common::*;
use sunset_core::*;
use sunset_types::{Loader, LoaderPolicy, LoaderSpec, Reason, Status};

impl Test {
    fn set_loader(&self, loader: Option<LoaderSpec>) -> Result<LoaderSet, SetLoaderError> {
        self.launcher.set_loader(self.id(), loader, |_| {}).wait().unwrap()
    }
}

fn fabric(version: Option<&str>) -> Option<LoaderSpec> {
    Some(LoaderSpec {
        kind: Loader::Fabric,
        policy: if version.is_some() { LoaderPolicy::Exact } else { LoaderPolicy::Latest },
        version: version.map(Into::into),
    })
}

#[test]
fn without_a_loader_mods_wait_for_one() {
    let t = on_26_1();
    t.changed();
    let set = t.set_loader(None).unwrap();
    assert!(set.changed() && set.old == fabric(None) && set.new.is_none());
    assert_eq!(set.mods, 1);
    // Only `instance.toml` changed.
    assert!(t.lock().loader.is_some());

    let vanilla = t.changed();
    let (from, to) = vanilla.change.diff.loader.clone().unwrap();
    assert_eq!((from.map(|l| l.kind), to), (Some(Loader::Fabric), None));
    let lock = t.lock();
    assert!(lock.loader.is_none());
    for m in &lock.mods {
        assert_eq!(m.status, Status::Suspended);
        assert_eq!(m.reason, Some(Reason::NoLoader));
    }

    t.set_loader(fabric(None)).unwrap();
    let back = t.changed();
    assert!(back.change.diff.loader.is_some());
    assert_eq!(active(&t.lock()), pairs(&[("lib", "lib-1"), ("zoom", "zoom-1")]));
}

#[test]
fn an_exact_version_has_to_exist() {
    let t = on_26_1();
    let error = t.set_loader(fabric(Some("0.0.1"))).unwrap_err();
    assert!(matches!(&error, SetLoaderError::NoVersion(v) if v == "0.0.1"), "{error:?}");
    assert_eq!(t.instance.spec().unwrap().loader, fabric(None));

    t.set_loader(fabric(Some("0.19.0"))).unwrap();
    t.changed();
    assert_eq!(t.lock().loader.unwrap().version, "0.19.0");
}

#[test]
fn the_same_loader_changes_nothing() {
    let t = on_26_1();
    let set = t.set_loader(fabric(None)).unwrap();
    assert!(!set.changed());
    let neoforge =
        LoaderSpec { kind: Loader::NeoForge, policy: LoaderPolicy::Latest, version: None };
    assert!(matches!(t.set_loader(Some(neoforge)), Err(SetLoaderError::NotYet(_))));
}

#[test]
fn a_held_instance_says_so() {
    let t = on_26_1();
    t.changed();
    bump(&t);
    t.changed();
    t.launcher.rollback(t.id(), |_| {}).wait().unwrap().unwrap();
    assert!(t.set_loader(None).unwrap().held);
}
