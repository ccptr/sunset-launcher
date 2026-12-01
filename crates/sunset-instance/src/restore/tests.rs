// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::File;

use tar::{Builder, EntryType, Header};

use super::*;
use crate::nbt::tests::level_dat;
use crate::worlds::tests::Test;

/// A world that was played in a newer game since it was backed up.
fn played(name: &str) -> (Test, Backup) {
    let t = Test::new(name);
    t.world("a", 1);
    let backup = t.back_up().remove(0);
    t.world("a", 2);
    t.put("a/new", "new");
    (t, backup)
}

fn version(t: &Test) -> Option<i32> {
    let worlds = t.worlds();
    assert!(worlds.iter().all(|(name, _)| name == "a"), "{worlds:?}");
    worlds.first()?.1
}

/// Whether it's all of one and nothing of the other.
fn is_whole(t: &Test, version: i32) -> bool {
    let region = fs::read_to_string(t.path("a/region/r.0.0.mca")).unwrap();
    region == format!("a in {version}") && t.path("a/new").exists() == (version == 2)
}

/// Nothing of ours is left in `saves/`.
fn assert_clean(t: &Test) {
    for entry in fs::read_dir(t.path("")).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(!name.to_string_lossy().starts_with(".sunset-"), "{name:?}");
    }
    assert!(!t.instance.restore_path().exists());
}

#[test]
fn worlds_are_restored_and_that_can_be_undone() {
    let (t, backup) = played("undo");
    let restored = t.claim().restore(&backup, Current::BackUp).unwrap();
    assert_eq!(restored.folder, t.path("a"));
    assert_eq!(version(&t), Some(1));
    assert!(is_whole(&t, 1));
    assert_clean(&t);
    let newer = restored.backup.unwrap();
    assert_eq!(newer.data_version(), Some(2));
    t.claim().restore(&newer, Current::Discard).unwrap();
    assert!(is_whole(&t, 2));
    assert_eq!(t.instance.all_backups().unwrap(), [newer, backup]);
}

#[test]
fn the_user_can_skip_backing_up_what_is_replaced() {
    let (t, backup) = played("discard");
    let restored = t.claim().restore(&backup, Current::Discard).unwrap();
    assert_eq!(restored.backup, None);
    assert!(is_whole(&t, 1));
    assert_eq!(t.instance.all_backups().unwrap(), [backup]);
    assert_clean(&t);
}

#[test]
fn open_worlds_are_never_replaced() {
    let (t, backup) = played("open-restore");
    let game = t.open("a");
    for current in [Current::BackUp, Current::Discard] {
        let e = t.claim().restore(&backup, current).unwrap_err();
        assert!(matches!(e, Error::WorldOpen(_)), "{e}");
    }
    assert!(is_whole(&t, 2));
    assert_clean(&t);
    drop(game);
    t.claim().restore(&backup, Current::BackUp).unwrap();
    assert!(is_whole(&t, 1));
}

#[test]
fn a_bad_backup_changes_nothing() {
    let (t, backup) = played("bad");
    let bytes = fs::read(&backup.path).unwrap();
    // The last of these only lacks some of its checksum.
    for len in [0, 1, bytes.len() / 2, bytes.len() - 1] {
        fs::write(&backup.path, &bytes[..len]).unwrap();
        let e = t.claim().restore(&backup, Current::BackUp).unwrap_err();
        assert!(matches!(e, Error::BadBackup { .. }), "{len}: {e}");
        assert_eq!(t.instance.all_backups().unwrap().len(), 1);
        assert!(is_whole(&t, 2));
        assert_clean(&t);
    }
}

#[test]
fn nothing_is_unpacked_outside_of_the_world() {
    let (t, backup) = played("evil");
    let evil = |name: &str, kind: EntryType| {
        let file = File::create(&backup.path).unwrap();
        let mut tar = Builder::new(zstd::stream::write::Encoder::new(file, 1).unwrap());
        let mut header = Header::new_gnu();
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(kind);
        header.set_size(0);
        if !matches!(kind, EntryType::Regular | EntryType::Directory) {
            header.set_link_name("level.dat").unwrap();
        }
        header.set_cksum();
        tar.append(&header, io::empty()).unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        let e = t.claim().restore(&backup, Current::BackUp).unwrap_err();
        assert!(matches!(e, Error::BadBackup { .. }), "{name}: {e}");
        assert!(is_whole(&t, 2));
        assert_clean(&t);
    };
    for name in ["/x", "../x", "a/../x", "a/../../x", "a", "a/b/../../../x"] {
        evil(name, EntryType::Regular);
    }
    evil("../x", EntryType::Directory);
    for kind in [EntryType::Symlink, EntryType::Link, EntryType::Fifo, EntryType::Char] {
        evil("a/x", kind);
    }
    if cfg!(windows) {
        evil("C:\\x", EntryType::Regular);
        evil("a\\..\\..\\x", EntryType::Regular);
    }
}

/// Stops restoring after each of its steps in turn, also when there is nothing to
/// replace, and recovering from that as well.
#[test]
fn a_crash_leaves_a_world_fully_old_or_fully_new() {
    for current in [Current::BackUp, Current::Discard] {
        let mut happened = false;
        for steps in 1.. {
            let (t, backup) = played("crash-restore");
            let claim = t.claim();
            let (result, finished) = file::after(steps, || claim.restore(&backup, current));
            // Dying while the replaced world is deleted is no failure.
            assert!(result.is_ok() || !finished, "{result:?}");
            drop(claim);
            t.claim();
            let new = version(&t) == Some(1);
            assert!(is_whole(&t, if new { 1 } else { 2 }), "after {steps} steps");
            assert!(new || !happened, "after {steps} steps");
            happened = new;
            assert!(!t.instance.restore_path().exists());
            // Nothing was lost.
            if current == Current::BackUp && new {
                let versions = t.instance.all_backups().unwrap();
                assert!(versions.iter().any(|b| b.data_version() == Some(2)));
            }
            t.claim().restore(&backup, Current::Discard).unwrap();
            assert!(is_whole(&t, 1));
            assert_clean(&t);
            if finished {
                break;
            }
        }
        assert!(happened);
    }
}

#[test]
fn a_crash_while_a_deleted_world_is_restored_leaves_all_or_nothing() {
    for steps in 1.. {
        let (t, backup) = played("crash-deleted");
        fs::remove_dir_all(t.path("a")).unwrap();
        let claim = t.claim();
        let (_, finished) = file::after(steps, || claim.restore(&backup, Current::BackUp));
        drop(claim);
        t.claim();
        assert!(version(&t).is_none() || is_whole(&t, 1), "after {steps} steps");
        t.claim().restore(&backup, Current::Discard).unwrap();
        assert!(is_whole(&t, 1));
        assert_clean(&t);
        if finished {
            break;
        }
    }
}

#[test]
fn crashing_again_while_recovering_is_fine() {
    for first in 1.. {
        let (t, backup) = played("crash-again");
        let claim = t.claim();
        let (_, finished) = file::after(first, || claim.restore(&backup, Current::Discard));
        drop(claim);
        for second in 1.. {
            let (claim, recovered) = file::after(second, || t.try_claim());
            drop(claim);
            if let Some(version) = version(&t) {
                assert!(is_whole(&t, version), "after {first}, then {second}");
            }
            if recovered {
                break;
            }
        }
        assert!(version(&t).is_some(), "after {first}");
        if finished {
            break;
        }
    }
}

/// Stops restoring when the world isn't where it was, and nothing is yet.
fn between(name: &str) -> (Test, Backup) {
    for steps in 1.. {
        let (t, backup) = played(name);
        let claim = t.claim();
        let (_, finished) = file::after(steps, || claim.restore(&backup, Current::Discard));
        assert!(!finished);
        drop(claim);
        if version(&t).is_none() {
            return (t, backup);
        }
    }
    unreachable!()
}

#[test]
fn a_world_made_before_a_crash_was_recovered_from_is_kept() {
    let (t, _) = between("made");
    t.put("a/level.dat", level_dat(3));
    t.put("a (restored)/level.dat", level_dat(4));
    t.claim();
    let all = [("a", 3), ("a (restored 2)", 1), ("a (restored)", 4)];
    assert_eq!(t.worlds(), all.map(|(name, version)| (name.to_owned(), Some(version))));
    assert_clean(&t);
}

#[test]
fn the_old_world_is_put_back_if_the_new_one_is_gone() {
    let (t, _) = between("gone");
    let new = fs::read_dir(t.path("")).unwrap().map(|e| e.unwrap().path());
    let new = new.filter(|p| p.extension().is_some_and(|e| e == "part")).collect::<Vec<_>>();
    assert_eq!(new.len(), 1);
    fs::remove_dir_all(&new[0]).unwrap();
    t.claim();
    assert!(is_whole(&t, 2));
    assert_clean(&t);
}

#[test]
fn an_instance_can_be_moved_before_it_recovers() {
    let (t, _) = between("moved");
    let text = fs::read_to_string(t.instance.restore_path()).unwrap();
    let here = t.outside("").to_str().unwrap().to_owned();
    assert!(!text.contains(here.trim_end_matches(['/', '\\'])), "{text}");
}

/// The same launcher carries on after an error, such as a full disk.
#[test]
fn a_failed_restore_is_finished_by_whatever_comes_next() {
    let (t, backup) = played("next-restore");
    for steps in 1.. {
        let claim = t.claim();
        let (_, finished) = file::after(steps, || claim.restore(&backup, Current::Discard));
        claim.back_up(|_| false).unwrap();
        assert!(version(&t).is_some(), "after {steps} steps");
        if finished {
            break;
        }
    }
}

#[cfg(unix)]
#[test]
fn a_linked_world_is_replaced_where_it_is() {
    let (t, backup) = played("linked-restore");
    let real = t.outside("elsewhere").join("real");
    fs::create_dir(t.outside("elsewhere")).unwrap();
    fs::rename(t.path("a"), &real).unwrap();
    std::os::unix::fs::symlink(&real, t.path("a")).unwrap();
    t.claim().restore(&backup, Current::BackUp).unwrap();
    assert!(t.path("a").is_symlink());
    assert!(is_whole(&t, 1));
    assert_eq!(fs::read_dir(t.outside("elsewhere")).unwrap().count(), 1);
    assert_clean(&t);
}
