// SPDX-License-Identifier: GPL-2.0-or-later
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha512};
use sunset_types::{FileHash, Sha1Hash};

use crate::client::{Failure, TRIES};
use crate::{Cancel, Client, Error};

/// How many files are downloaded at once.
pub(crate) const WORKERS: usize = 8;
/// Longest file accepted when its size isn't known beforehand.
const MAX_FILE: u64 = 4 << 30;
const PROGRESS_EVERY: Duration = Duration::from_millis(50);

/// Modrinth gives SHA-512; Mojang and CurseForge only give SHA-1. Fabric has
/// both for what is recent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Checksum {
    Sha1(Sha1Hash),
    Sha512(FileHash),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    /// Where to get it, most preferred first.
    pub urls: Vec<String>,
    /// Where it goes. Its folder is created; a file already there is replaced.
    pub to: PathBuf,
    pub checksum: Option<Checksum>,
    pub size: Option<u64>,
}

impl Checksum {
    pub fn matches(&self, mut contents: impl Read) -> io::Result<bool> {
        Ok(match self {
            Self::Sha1(expected) => {
                let mut sha1 = Sha1::new();
                feed(&mut contents, |bytes| sha1.update(bytes))?;
                Sha1Hash::from_bytes(sha1.finalize().into()) == *expected
            }
            Self::Sha512(expected) => {
                let mut sha512 = Sha512::new();
                feed(&mut contents, |bytes| sha512.update(bytes))?;
                FileHash::from_bytes(sha512.finalize().into()) == *expected
            }
        })
    }
}

fn feed(contents: &mut impl Read, mut to: impl FnMut(&[u8])) -> io::Result<()> {
    let mut buffer = vec![0; 64 << 10];
    loop {
        match contents.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => to(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

impl Download {
    /// Whether a file of the right size is where it goes. Files only get there
    /// once they match their checksum, so this is enough for those that never
    /// change.
    pub fn is_there(&self) -> bool {
        fs::metadata(&self.to)
            .is_ok_and(|file| file.is_file() && self.size.is_none_or(|size| size == file.len()))
    }

    /// Whether what is where it goes matches its checksum. Reads all of it.
    pub fn is_intact(&self) -> bool {
        let matches = |checksum: Checksum| {
            File::open(&self.to).and_then(|f| checksum.matches(f)).unwrap_or(false)
        };
        self.is_there() && self.checksum.is_none_or(matches)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub hash: FileHash,
    pub size: u64,
}

/// Progress of the download at `index`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Started {
        index: usize,
    },
    /// `received` goes back to 0 when the file is tried again.
    Progress {
        index: usize,
        received: u64,
    },
    Retrying {
        index: usize,
        error: String,
    },
    Finished {
        index: usize,
    },
}

/// Why a batch stopped, and at which download.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct BatchError {
    /// Absent when the batch was cancelled.
    pub index: Option<usize>,
    pub error: Error,
}

/// Downloads every file, several at once. Each one only appears in its place
/// when it is complete and matches its checksum. The first failure stops the
/// rest; what had finished by then stays. `on_event` runs on this thread.
pub fn download_all(
    client: &Client,
    downloads: &[Download],
    cancel: &Cancel,
    mut on_event: impl FnMut(Event),
) -> Result<Vec<Downloaded>, BatchError> {
    let stop = cancel.child();
    let next = AtomicUsize::new(0);
    let mut done: Vec<Option<Downloaded>> = vec![None; downloads.len()];
    let mut failed = None;
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..WORKERS.min(downloads.len()) {
            let (tx, stop, next) = (tx.clone(), &stop, &next);
            scope.spawn(move || {
                while !stop.is_cancelled() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(download) = downloads.get(index) else { break };
                    let worker = Worker { client, download, index, stop, tx: &tx };
                    let result = worker.run();
                    // Nobody is listening if the callback panicked.
                    if tx.send(Message::Done(index, result)).is_err() {
                        stop.cancel();
                    }
                }
            });
        }
        drop(tx);
        for message in rx {
            match message {
                Message::Event(event) => on_event(event),
                Message::Done(index, Ok(file)) => {
                    done[index] = Some(file);
                    on_event(Event::Finished { index });
                }
                // Those that were stopped because of another one.
                Message::Done(_, Err(Error::Cancelled)) => {}
                Message::Done(index, Err(error)) => {
                    stop.cancel();
                    failed.get_or_insert(BatchError { index: Some(index), error });
                }
            }
        }
    });
    if let Some(failed) = failed {
        return Err(failed);
    }
    // Incomplete without a failure means it was cancelled.
    let done: Option<Vec<Downloaded>> = done.into_iter().collect();
    done.ok_or(BatchError { index: None, error: Error::Cancelled })
}

enum Message {
    Event(Event),
    Done(usize, Result<Downloaded, Error>),
}

struct Worker<'a> {
    client: &'a Client,
    download: &'a Download,
    index: usize,
    stop: &'a Cancel,
    tx: &'a Sender<Message>,
}

impl Worker<'_> {
    fn send(&self, event: Event) {
        if self.tx.send(Message::Event(event)).is_err() {
            self.stop.cancel();
        }
    }

    /// Tries the URLs in turn. One that won't ever work is dropped, the others
    /// are gone back to until there have been enough tries.
    fn run(&self) -> Result<Downloaded, Error> {
        self.send(Event::Started { index: self.index });
        let path = &self.download.to;
        let mut urls: VecDeque<&str> = self.download.urls.iter().map(String::as_str).collect();
        let mut tries = 0;
        let mut last = Error::NoUrl { path: path.clone() };
        while let Some(url) = urls.pop_front() {
            tries += 1;
            let failure = match self.attempt(url) {
                Ok(file) => return Ok(file),
                Err(failure) => failure,
            };
            if matches!(failure.error, Error::File { .. } | Error::Cancelled) {
                return Err(failure.error);
            }
            let delay = self.client.delay(&failure, tries, TRIES);
            // Another URL doesn't have to wait for this one.
            let wait = if urls.is_empty() { delay.unwrap_or_default() } else { Duration::ZERO };
            if delay.is_some() {
                urls.push_back(url);
            }
            if !urls.is_empty() {
                let error = failure.error.to_string();
                self.send(Event::Retrying { index: self.index, error });
                self.stop.sleep(wait);
            }
            last = failure.error;
        }
        Err(last)
    }

    fn attempt(&self, url: &str) -> Result<Downloaded, Failure> {
        let response = self.client.fetch(url, self.stop)?;
        let limit = self.download.size.unwrap_or(MAX_FILE);
        let mut body = response.into_body().into_with_config().limit(u64::MAX).reader();
        let mut part = Part::create(&self.download.to)?;
        let mut sha512 = Sha512::new();
        let mut sha1 = match self.download.checksum {
            Some(Checksum::Sha1(_)) => Some(Sha1::new()),
            _ => None,
        };
        let mut buffer = vec![0; 64 << 10];
        let mut received = 0;
        let mut reported = Instant::now();
        loop {
            if self.stop.is_cancelled() {
                return Err(Error::Cancelled.into());
            }
            let n = body.read(&mut buffer).map_err(|e| Error::http(url, ureq::Error::from(e)))?;
            if n == 0 {
                break;
            }
            received += n as u64;
            if received > limit {
                return Err(match self.download.size {
                    Some(expected) => Error::Size { url: url.to_owned(), expected, got: received },
                    None => Error::TooLarge { url: url.to_owned(), limit },
                }
                .into());
            }
            sha512.update(&buffer[..n]);
            if let Some(sha1) = &mut sha1 {
                sha1.update(&buffer[..n]);
            }
            part.write(&buffer[..n])?;
            if reported.elapsed() >= PROGRESS_EVERY {
                reported = Instant::now();
                self.send(Event::Progress { index: self.index, received });
            }
        }
        if let Some(expected) = self.download.size.filter(|&size| size != received) {
            return Err(Error::Size { url: url.to_owned(), expected, got: received }.into());
        }
        let hash = FileHash::from_bytes(sha512.finalize().into());
        let matches = match self.download.checksum {
            None => true,
            Some(Checksum::Sha512(expected)) => hash == expected,
            Some(Checksum::Sha1(expected)) => {
                sha1.is_some_and(|sha1| Sha1Hash::from_bytes(sha1.finalize().into()) == expected)
            }
        };
        if !matches {
            return Err(Error::Checksum { url: url.to_owned() }.into());
        }
        part.finish()?;
        Ok(Downloaded { hash, size: received })
    }
}

/// A file being written next to where it will go. Deleted unless finished.
struct Part<'a> {
    to: &'a Path,
    path: PathBuf,
    file: Option<File>,
}

impl<'a> Part<'a> {
    fn create(to: &'a Path) -> Result<Self, Error> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let error = |path: &Path, source| Error::File { path: path.to_owned(), source };
        let folder = to.parent().unwrap_or(Path::new(""));
        if !folder.as_os_str().is_empty() {
            fs::create_dir_all(folder).map_err(|e| error(folder, e))?;
        }
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!(".sunset-{}-{count}.part", std::process::id()));
        let mut options = OpenOptions::new();
        let opened = options.write(true).create_new(true).open(&path).or_else(|e| {
            // Left by a crashed launcher that had the same process id.
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(e);
            }
            fs::remove_file(&path)?;
            options.open(&path)
        });
        let file = opened.map_err(|e| error(&path, e))?;
        Ok(Self { to, path, file: Some(file) })
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let Some(file) = &mut self.file else { return Ok(()) };
        file.write_all(bytes).map_err(|source| Error::File { path: self.path.clone(), source })
    }

    fn finish(mut self) -> Result<(), Error> {
        let Some(file) = self.file.take() else { return Ok(()) };
        // On disk before it gets its name, so that a name never stands for
        // half a file. Closed first, or Windows won't rename it.
        let renamed = file.sync_all().and_then(|()| {
            drop(file);
            fs::rename(&self.path, self.to)
        });
        renamed.map_err(|source| {
            let _ = fs::remove_file(&self.path);
            Error::File { path: self.to.to_owned(), source }
        })
    }
}

impl Drop for Part<'_> {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.path);
        }
    }
}
