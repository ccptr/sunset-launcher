// SPDX-License-Identifier: GPL-2.0-or-later
//! Blocking HTTP: JSON and text requests, and a pool that downloads files in parallel.

mod cancel;
mod client;
mod download;
mod error;

pub use cancel::{Cancel, OnCancel};
pub use client::{Client, Config, USER_AGENT};
pub use download::{BatchError, Checksum, Download, Downloaded, Event, download_all};
pub use error::Error;

/// Percent-encodes one path segment or query value.
pub fn encode(s: &str) -> impl std::fmt::Display + '_ {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const RESERVED: &AsciiSet =
        &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    utf8_percent_encode(s, RESERVED)
}
