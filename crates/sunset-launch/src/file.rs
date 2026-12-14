// SPDX-License-Identifier: GPL-2.0-or-later
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};
use std::{fs, io};

use zip::ZipArchive;
use zip::result::ZipError;

use crate::context::exists;
use crate::{LaunchCtx, LaunchError, LaunchEvent, Step};

pub fn error(path: &Path) -> impl FnOnce(io::Error) -> LaunchError {
    move |source| LaunchError::File { path: path.to_owned(), source }
}

pub fn read(path: &Path) -> Result<Vec<u8>, LaunchError> {
    fs::read(path).map_err(error(path))
}

/// A path nothing else has, for something that isn't finished.
pub fn part_path(folder: &Path) -> PathBuf {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    folder.join(format!(".sunset-{}-{now:x}-{count}.part", std::process::id()))
}

/// How old something unfinished has to be for nobody to be working on it. What
/// is being downloaded is written to at least every 30 seconds.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

/// Removes what crashed launchers left unfinished, also in the folders below. It
/// does no harm if that fails.
pub fn clean(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        // Of a link itself, which isn't followed.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            clean(&entry.path());
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with(".sunset-") && name.ends_with(".part")) {
            continue;
        }
        let age = entry.metadata().and_then(|file| file.modified()).map(|time| time.elapsed());
        if matches!(age, Ok(Ok(age)) if age >= ABANDONED) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Whole, or not at all.
pub fn write(contents: impl Read, size: u64, to: &Path) -> io::Result<()> {
    let folder = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    let part = part_path(folder);
    let written = try_write(contents, size, &part).and_then(|()| fs::rename(&part, to));
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

fn try_write(contents: impl Read, size: u64, part: &Path) -> io::Result<()> {
    let mut file = File::create_new(part)?;
    // One byte more than there should be, so that its end is reached, which is
    // where its checksum is compared.
    let written = io::copy(&mut contents.take(size + 1), &mut file)?;
    if written != size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "it isn't as long as it says"));
    }
    // On disk before it gets its name, so a name never stands for half a file.
    file.sync_all()
}

/// Why an entry of a jar couldn't be unpacked.
pub enum Unpack {
    /// The jar can't be read.
    Zip(ZipError),
    /// Where it goes can't be written to.
    File(PathBuf, io::Error),
}

/// Unpacks entry `index` of `zip` to `path`, unless it's there already: with
/// the right size, or when all is read, the same contents. What is there
/// otherwise is replaced whole, unless the check only reports.
pub fn unpack(
    zip: &mut ZipArchive<File>,
    index: usize,
    path: &Path,
    ctx: &mut LaunchCtx,
) -> Result<(), Unpack> {
    let check = ctx.check;
    if check.done(path) {
        return Ok(());
    }
    let (size, good) = {
        let entry = zip.by_index(index).map_err(Unpack::Zip)?;
        let size = entry.size();
        let there = fs::metadata(path).is_ok_and(|f| f.is_file() && f.len() == size);
        let good = match (there, check.reads_all()) {
            (false, _) => false,
            (true, false) => true,
            (true, true) => has(entry, path).map_err(|e| Unpack::Zip(e.into()))?,
        };
        (size, good)
    };
    if good {
        check.did(path);
        return Ok(());
    }
    let (step, owned) = (Step::Game, path.to_owned());
    match exists(path) {
        true => ctx.send(LaunchEvent::Damaged { step, path: owned }),
        false if check.reads_all() => ctx.send(LaunchEvent::Missing { step, path: owned }),
        false => {}
    }
    if !check.changes() {
        check.did(path);
        return Ok(());
    }
    let entry = zip.by_index(index).map_err(Unpack::Zip)?;
    match write(entry, size, path) {
        Ok(()) => {
            check.did(path);
            Ok(())
        }
        Err(e) if check.reads_all() => {
            check.did(path);
            let (path, error) = (path.to_owned(), e.to_string());
            ctx.send(LaunchEvent::Unreplaced { step, path, error });
            Ok(())
        }
        Err(e) => Err(Unpack::File(path.to_owned(), e)),
    }
}

/// Whether the file at `path` has what `contents` reads, which is all read
/// unless they differ. Only `contents`' errors are errors: a file that can't
/// be read hasn't got them.
pub fn has(mut contents: impl Read, path: &Path) -> io::Result<bool> {
    let Ok(mut file) = File::open(path) else { return Ok(false) };
    let (mut want, mut got) = (vec![0; 64 << 10], vec![0; 64 << 10]);
    loop {
        let n = match contents.read(&mut want) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if n == 0 {
            // Then the file has to end too.
            return Ok(matches!(file.read(&mut got[..1]), Ok(0)));
        }
        if file.read_exact(&mut got[..n]).is_err() || want[..n] != got[..n] {
            return Ok(false);
        }
    }
}
