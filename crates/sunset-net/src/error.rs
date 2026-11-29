// SPDX-License-Identifier: GPL-2.0-or-later
use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server answered, but not with success.
    #[error("{url} answered {code}{}{message}", if message.is_empty() { "" } else { ": " })]
    Status { url: String, code: u16, message: String },
    /// The request didn't get a complete answer.
    #[error("{url}: {source}")]
    Http { url: String, source: Box<ureq::Error> },
    #[error("{url} gave an unexpected answer: {source}")]
    Json { url: String, source: serde_json::Error },
    #[error("{url} sent a file that doesn't match its checksum")]
    Checksum { url: String },
    #[error("{url} sent {got} bytes instead of {expected}")]
    Size { url: String, expected: u64, got: u64 },
    #[error("{url} sent more than {limit} bytes")]
    TooLarge { url: String, limit: u64 },
    #[error("there is nowhere to download {} from", path.display())]
    NoUrl { path: PathBuf },
    #[error("{}: {source}", path.display())]
    File { path: PathBuf, source: io::Error },
    #[error("cancelled")]
    Cancelled,
}

impl Error {
    pub(crate) fn http(url: &str, source: ureq::Error) -> Self {
        Self::Http { url: url.to_owned(), source: Box::new(source) }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Status { code: 404, .. })
    }

    /// Whether there seems to be no network at all.
    pub fn is_offline(&self) -> bool {
        let Self::Http { source, .. } = self else { return false };
        match &**source {
            ureq::Error::HostNotFound => true,
            ureq::Error::Io(e) => matches!(
                e.kind(),
                io::ErrorKind::NetworkUnreachable
                    | io::ErrorKind::NetworkDown
                    | io::ErrorKind::HostUnreachable
            ),
            _ => false,
        }
    }

    /// Whether the same request may work a moment later.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Status { code, .. } => matches!(code, 408 | 429 | 500 | 502 | 503 | 504),
            Self::Http { source, .. } => match &**source {
                // A certificate that isn't trusted comes as invalid data.
                ureq::Error::Io(e) if e.kind() == io::ErrorKind::InvalidData => false,
                ureq::Error::Io(_)
                | ureq::Error::Timeout(_)
                | ureq::Error::Protocol(_)
                | ureq::Error::ConnectionFailed
                | ureq::Error::BodyStalled
                | ureq::Error::Decompress(..) => !self.is_offline(),
                _ => false,
            },
            Self::Checksum { .. } | Self::Size { .. } => true,
            Self::Json { .. }
            | Self::TooLarge { .. }
            | Self::NoUrl { .. }
            | Self::File { .. }
            | Self::Cancelled => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_network_is_not_worth_trying_again() {
        use io::ErrorKind::*;
        for (kind, offline, transient) in [
            (NetworkUnreachable, true, false),
            (NetworkDown, true, false),
            (HostUnreachable, true, false),
            (ConnectionReset, false, true),
            (TimedOut, false, true),
            // A certificate that isn't trusted.
            (InvalidData, false, false),
        ] {
            let error = Error::http("https://example.com", ureq::Error::Io(kind.into()));
            assert_eq!((error.is_offline(), error.is_transient()), (offline, transient), "{kind}");
        }
    }
}
