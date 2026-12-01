// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use crate::Current;
use crate::nbt::tests::level_dat;
use crate::worlds::tests::Test;

/// What is in `backups/`, by name.
fn made(t: &Test) -> Vec<String> {
    let mut all = t.instance.all_backups().unwrap();
    all.sort_by(|a, b| (&a.world, a.made).cmp(&(&b.world, b.made)));
    all.into_iter().map(|b| b.world.into_string().unwrap()).collect()
}

fn refused(result: Result<Vec<Backup>, Error>) -> Vec<String> {
    match result {
        Err(Error::NotBackedUp(not)) => {
            not.into_iter().map(|n| n.world.into_string().unwrap()).collect()
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn all_of_a_world_is_backed_up() {
    let t = Test::new("all");
    t.world("My World ☃", 4671);
    let long = format!("My World ☃/{}/{}", "a".repeat(120), "b".repeat(120));
    t.put(&long, "long");
    t.put("My World ☃/empty", "");
    t.put("My World ☃/big", (0..1_000_000u32).flat_map(u32::to_le_bytes).collect::<Vec<_>>());
    // Only the one at the top is the game's.
    t.put("My World ☃/data/session.lock", "kept");
    t.put("My World ☃/.hidden/x", "x");
    fs::create_dir(t.path("My World ☃/no files")).unwrap();
    let mut files = Test::files(&t.path("My World ☃"));
    let backups = t.back_up();
    assert_eq!(backups.len(), 1);
    assert_eq!(t.instance.backups("My World ☃".as_ref()).unwrap(), backups);
    assert_eq!(backups[0].data_version(), Some(4671));
    assert_eq!(backups[0].size, fs::metadata(&backups[0].path).unwrap().len());
    fs::remove_dir_all(t.path("My World ☃")).unwrap();
    let restored = t.claim().restore(&backups[0], Current::BackUp).unwrap();
    assert_eq!(restored.backup, None);
    files.retain(|(name, _)| name != SESSION_LOCK);
    assert_eq!(Test::files(&restored.folder), files);
}

#[test]
fn only_the_start_is_needed_for_the_version() {
    let t = Test::new("start");
    t.put("a/AAA", vec![1; 1 << 20]);
    t.put("a/.first", "1");
    t.put("a/level.dat", "nonsense");
    t.put("a/level.dat_old", level_dat(9));
    let backup = &t.back_up()[0];
    let mut archive = backup.open().unwrap();
    let entries = archive.entries().unwrap().take(2);
    let names: Vec<_> = entries.map(|e| inside(&e.unwrap().path().unwrap()).unwrap()).collect();
    assert_eq!(names, [Path::new("level.dat"), Path::new("level.dat_old")]);
    assert_eq!(backup.data_version(), Some(9));
}

#[test]
fn modification_times_are_kept() {
    let t = Test::new("times");
    t.world("a", 1);
    let time = UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    let file = File::options().write(true).open(t.path("a/level.dat")).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let backup = &t.back_up()[0];
    t.claim().restore(backup, Current::Discard).unwrap();
    assert_eq!(fs::metadata(t.path("a/level.dat")).unwrap().modified().unwrap(), time);
}

#[test]
fn worlds_can_be_skipped() {
    let t = Test::new("skip");
    t.world("a", 1);
    t.world("b", 1);
    assert_eq!(t.claim().back_up(|_| true).unwrap(), []);
    assert_eq!(made(&t), [""; 0]);
    t.claim().back_up(|w| w.name == "a").unwrap();
    assert_eq!(made(&t), ["b"]);
}

#[test]
fn an_open_world_stops_all_backups_unless_skipped() {
    let t = Test::new("open-backup");
    for world in ["a", "b", "c"] {
        t.world(world, 1);
    }
    let games = [t.open("a"), t.open("c")];
    assert_eq!(refused(t.claim().back_up(|_| false)), ["a", "c"]);
    assert_eq!(made(&t), [""; 0]);
    t.claim().back_up(|w| w.name != "b").unwrap();
    assert_eq!(made(&t), ["b"]);
    drop(games);
    t.back_up();
    assert_eq!(made(&t), ["a", "b", "b", "c"]);
}

/// On Unix, closing any other handle of the file would let go of it.
#[test]
fn a_world_stays_held_while_it_is_backed_up() {
    let t = Test::new("held");
    t.world("a", 1);
    let held = hold("a".as_ref(), &t.path("a")).unwrap();
    let part = Part::new(&t.instance, "a".as_ref(), &t.path("a")).unwrap();
    let probe = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "worlds::tests::game"])
        .env("SUNSET_TEST_WORLD", t.path("a"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(!probe.status.success(), "it could be opened");
    drop((part, held));
    drop(t.open("a"));
}

#[cfg(unix)]
#[test]
fn links_are_followed_but_not_in_circles() {
    use std::os::unix::fs::symlink;
    let t = Test::new("links");
    t.world("a", 1);
    fs::rename(t.path("a/region"), t.outside("region")).unwrap();
    symlink(t.outside("region"), t.path("a/region")).unwrap();
    let files = Test::files(&t.path("a"));
    let backup = &t.back_up()[0];
    t.claim().restore(backup, Current::Discard).unwrap();
    assert!(!t.path("a/region").is_symlink());
    let restored = Test::files(&t.path("a"));
    assert!(restored.iter().all(|f| files.contains(f)) && restored.len() == files.len() - 1);
    assert!(t.outside("region/r.0.0.mca").exists());
    t.world("b", 1);
    symlink("..", t.path("b/region/up")).unwrap();
    assert_eq!(refused(t.claim().back_up(|_| false)), ["b"]);
    fs::remove_file(t.path("b/region/up")).unwrap();
    symlink("nowhere", t.path("b/dangling")).unwrap();
    assert_eq!(refused(t.claim().back_up(|_| false)), ["b"]);
    fs::remove_file(t.path("b/dangling")).unwrap();
    // Opening it would wait forever.
    let _socket = std::os::unix::net::UnixListener::bind(t.path("b/socket")).unwrap();
    assert_eq!(refused(t.claim().back_up(|_| false)), ["b"]);
    assert_eq!(made(&t), ["a"]);
}

#[test]
fn a_crash_leaves_no_half_backups() {
    for steps in 1.. {
        let t = Test::new("crash-backup");
        t.world("a", 1);
        t.world("b", 2);
        let claim = t.claim();
        let (result, finished) = file::after(steps, || claim.back_up(|_| false));
        assert_eq!(result.is_ok(), finished, "{result:?}");
        for backup in t.instance.all_backups().unwrap() {
            let version = if backup.world == "a" { 1 } else { 2 };
            assert_eq!(backup.data_version(), Some(version));
            let to = t.outside(&format!("unpacked {}", backup.world.display()));
            backup.unpack(&to).unwrap();
        }
        // What was left is cleaned up by the next.
        claim.back_up(|_| false).unwrap();
        for (name, _) in Test::files(&t.outside("backups")) {
            assert!(!name.ends_with(".part"), "{name} after {steps} steps");
        }
        if finished {
            break;
        }
    }
}

#[test]
fn old_backups_are_pruned() {
    let t = Test::new("prune");
    let folder = t.outside("backups").join("t");
    // Worlds, the second it was made, and how large it is.
    let put = |world: &str, second: i64, size: usize| {
        let folder = folder.join(world);
        fs::create_dir_all(&folder).unwrap();
        let made = Timestamp::from_second(1_800_000_000 + second).unwrap();
        fs::write(folder.join(name(made)), vec![0; size]).unwrap();
    };
    for second in 0..4 {
        put("a", second, 10);
    }
    put("b", 1, 10);
    put("b", 5, 10);
    // It's from before everything else.
    put("c", -9, 100);
    fs::write(folder.join("a/notes.txt"), "the user's").unwrap();
    let left = || -> Vec<_> {
        let mut all = t.instance.all_backups().unwrap();
        all.sort_by(|a, b| (&a.world, a.made).cmp(&(&b.world, b.made)));
        let second = |b: &Backup| b.made.as_second() - 1_800_000_000;
        all.iter().map(|b| (b.world.to_str().unwrap().to_owned(), second(b))).collect()
    };
    let s = |world: &str, second| (world.to_owned(), second);
    let claim = t.claim();
    assert_eq!(claim.prune(4, None).unwrap(), []);
    assert_eq!(claim.prune(3, Some(150)).unwrap().len(), 1);
    assert_eq!(left(), [s("a", 1), s("a", 2), s("a", 3), s("b", 1), s("b", 5), s("c", -9)]);
    // The oldest that isn't a world's latest.
    assert_eq!(claim.prune(3, Some(130)).unwrap().len(), 2);
    assert_eq!(left(), [s("a", 2), s("a", 3), s("b", 5), s("c", -9)]);
    assert_eq!(claim.prune(0, Some(0)).unwrap().len(), 1);
    assert_eq!(left(), [s("a", 3), s("b", 5), s("c", -9)]);
    assert!(folder.join("a/notes.txt").exists());
}

#[test]
fn names_are_read_as_they_are_written() {
    let made: Timestamp = "2026-11-30T14:02:11.120Z".parse().unwrap();
    assert_eq!(name(made), "2026-11-30T14-02-11.120Z.tar.zst");
    assert_eq!(parse_name(&name(made)), Some(made));
    for bad in ["", ".tar.zst", "x.tar.zst", "2026-11-30T14-02-11.120Z", ".sunset-1-1-1.part"] {
        assert_eq!(parse_name(bad), None, "{bad}");
    }
}

#[test]
fn backups_in_the_same_instant_are_all_kept() {
    let t = Test::new("instant");
    t.put("a/level.dat", level_dat(1));
    let claim = t.claim();
    for _ in 0..20 {
        claim.back_up(|_| false).unwrap();
    }
    assert_eq!(made(&t).len(), 20);
}

#[test]
fn files_that_change_size_are_noticed_or_cut() {
    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::Regular);
    header.set_size(4);
    let mut tar = Builder::new(Vec::new());
    append_data(&mut tar, header.clone(), Path::new("a/x"), &b"123456"[..]).unwrap();
    append_data(&mut tar, header.clone(), Path::new("a/y"), &b"1234"[..]).unwrap();
    let written = tar.into_inner().unwrap();
    let mut archive = Archive::new(&*written);
    for entry in archive.entries().unwrap() {
        assert_eq!(io::read_to_string(entry.unwrap()).unwrap(), "1234");
    }
    let mut tar = Builder::new(Vec::new());
    append_data(&mut tar, header, Path::new("a/z"), &b"123"[..]).unwrap_err();
}
