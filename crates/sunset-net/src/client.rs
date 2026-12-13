// SPDX-License-Identifier: GPL-2.0-or-later
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::crypto::CryptoProvider;
use serde::Serialize;
use serde::de::DeserializeOwned;
use ureq::http::{Response, Uri};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Body};

use crate::{Cancel, Error};

pub const USER_AGENT: &str = concat!(
    "sunset-launcher/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ccptr/sunset-launcher)"
);

/// Tries of one request, the first included.
pub(crate) const TRIES: u32 = 4;
/// Longest JSON answer that is read. Modrinth's longest version lists are a
/// few MiB.
const MAX_JSON: u64 = 64 << 20;
/// Longest text that is read, such as a checksum in a file of its own.
const MAX_TEXT: u64 = 64 << 10;

#[derive(Debug, Clone)]
pub struct Config {
    pub user_agent: String,
    /// Refuse anything but HTTPS, also when redirected.
    pub https_only: bool,
    /// How long to wait before the second try. It doubles for each one after.
    pub retry_delay: Duration,
    /// A server that asks for a longer wait than this isn't tried again.
    pub max_wait: Duration,
    pub connect_timeout: Duration,
    /// How long nothing at all may arrive.
    pub stall_timeout: Duration,
    /// How long one try of a request for JSON or text may take altogether.
    pub json_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            user_agent: USER_AGENT.to_owned(),
            https_only: true,
            retry_delay: Duration::from_millis(500),
            max_wait: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(10),
            stall_timeout: Duration::from_secs(30),
            json_timeout: Duration::from_secs(60),
        }
    }
}

/// An HTTP client. Clones share their connections.
#[derive(Debug, Clone)]
pub struct Client {
    agent: Agent,
    config: Arc<Config>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new(Config::default())
    }
}

/// One try that didn't work, and how long the server said to wait.
pub(crate) struct Failure {
    pub error: Error,
    pub wait: Option<Duration>,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self { error, wait: None }
    }
}

impl Client {
    pub fn new(config: Config) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(crypto())
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent = Agent::config_builder()
            .tls_config(tls)
            .user_agent(&config.user_agent)
            .https_only(config.https_only)
            .http_status_as_error(false)
            .timeout_resolve(Some(config.connect_timeout))
            .timeout_connect(Some(config.connect_timeout))
            .timeout_per_read(Some(config.stall_timeout))
            .timeout_per_write(Some(config.stall_timeout))
            .timeout_recv_response(Some(config.stall_timeout))
            .max_idle_connections_per_host(crate::download::WORKERS)
            .build();
        let agent = Agent::with_parts(agent, DefaultConnector::new(), Lookup::default());
        Self { agent, config: Arc::new(config) }
    }

    /// GETs JSON, trying again if the failure looks temporary.
    pub fn get<T: DeserializeOwned>(&self, url: &str) -> Result<T, Error> {
        json(url, &self.body(url, MAX_JSON, || self.call(url))?)
    }

    /// GETs a short text, trying again like for JSON. What isn't UTF-8 in it is
    /// replaced.
    pub fn text(&self, url: &str) -> Result<String, Error> {
        let body = self.body(url, MAX_TEXT, || self.call(url))?;
        Ok(String::from_utf8_lossy(&body).into_owned())
    }

    /// GETs JSON with an access token, trying again like [`Client::get`]. The
    /// token goes only in the request's header, never in an error.
    pub fn get_authorized<T: DeserializeOwned>(&self, url: &str, token: &str) -> Result<T, Error> {
        self.get_with(url, &[("authorization", &format!("Bearer {token}"))])
    }

    /// GETs JSON with headers of its own, such as an API key, trying again like
    /// [`Client::get`]. They go only in the request, never in an error.
    pub fn get_with<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
    ) -> Result<T, Error> {
        let body = self.body(url, MAX_JSON, || {
            let mut request = self.agent.get(url).header("accept", "application/json");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            request.config().timeout_global(Some(self.config.json_timeout)).build().call()
        })?;
        json(url, &body)
    }

    fn call(&self, url: &str) -> Result<Response<Body>, ureq::Error> {
        let request = self.agent.get(url).config();
        request.timeout_global(Some(self.config.json_timeout)).build().call()
    }

    /// POSTs JSON and reads JSON back. It is tried again like a GET, so it's
    /// only for requests that change nothing.
    pub fn post<B: Serialize, T: DeserializeOwned>(&self, url: &str, body: &B) -> Result<T, Error> {
        self.post_with(url, body, &[])
    }

    /// [`Client::post`] with headers of its own, as [`Client::get_with`].
    pub fn post_with<B: Serialize, T: DeserializeOwned>(
        &self,
        url: &str,
        body: &B,
        headers: &[(&str, &str)],
    ) -> Result<T, Error> {
        let body = serde_json::to_vec(body)
            .map_err(|source| Error::Json { url: url.to_owned(), source })?;
        let body = self.body(url, MAX_JSON, || {
            let mut request = self.agent.post(url).content_type("application/json");
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let request = request.config();
            request.timeout_global(Some(self.config.json_timeout)).build().send(&body[..])
        })?;
        json(url, &body)
    }

    fn body(
        &self,
        url: &str,
        limit: u64,
        send: impl Fn() -> Result<Response<Body>, ureq::Error>,
    ) -> Result<Vec<u8>, Error> {
        let mut tries = 0;
        loop {
            tries += 1;
            let body = check(url, send()).and_then(|r| Ok(read(url, r, limit)?));
            match body {
                Ok(body) => return Ok(body),
                Err(failure) => match self.delay(&failure, tries, TRIES) {
                    Some(delay) => std::thread::sleep(delay),
                    None => return Err(failure.error),
                },
            }
        }
    }

    /// How long to wait before trying again, if it's worth it.
    pub(crate) fn delay(&self, failure: &Failure, tries: u32, max: u32) -> Option<Duration> {
        let usual = self.config.retry_delay * 2u32.pow((tries - 1).min(6));
        let delay = failure.wait.map_or(usual, |asked| asked.max(usual));
        let again = failure.error.is_transient()
            && tries < max
            && failure.wait.is_none_or(|asked| asked <= self.config.max_wait);
        again.then_some(delay)
    }

    /// GETs a file's bytes as they are, without compression on the way.
    pub(crate) fn fetch(&self, url: &str, cancel: &Cancel) -> Result<Response<Body>, Failure> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        check(url, self.agent.get(url).header("accept-encoding", "identity").call())
    }
}

/// Finds hosts the usual way, but says so when it can't: the standard library
/// gives an error that only its text tells from any other.
#[derive(Debug, Default)]
struct Lookup(DefaultResolver);

impl Resolver for Lookup {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        self.0.resolve(uri, config, timeout).map_err(|e| match e {
            ureq::Error::Io(_) => ureq::Error::HostNotFound,
            e => e,
        })
    }
}

fn crypto() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    PROVIDER.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())).clone()
}

fn check(
    url: &str,
    response: Result<Response<Body>, ureq::Error>,
) -> Result<Response<Body>, Failure> {
    let mut response = response.map_err(|e| Error::http(url, e))?;
    if response.status().is_success() {
        return Ok(response);
    }
    let code = response.status().as_u16();
    let seconds = |name| -> Option<Duration> {
        let value = response.headers().get(name)?.to_str().ok()?;
        value.trim().parse().ok().map(Duration::from_secs)
    };
    let wait = match code {
        429 => seconds("retry-after").or_else(|| seconds("x-ratelimit-reset")),
        _ => seconds("retry-after"),
    };
    // The body only explains the status, so failing to read it is fine.
    let mut body = Vec::new();
    let _ = response.body_mut().as_reader().take(4096).read_to_end(&mut body);
    let message = message(&body);
    Err(Failure { error: Error::Status { url: url.to_owned(), code, message }, wait })
}

/// What an error's body says, made fit to print.
fn message(body: &[u8]) -> String {
    let json: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    let field = |name: &str| json.as_ref()?.get(name)?.as_str().map(str::to_owned);
    let text = field("description")
        .or_else(|| field("errorMessage"))
        .or_else(|| field("message"))
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());
    // A page of HTML says nothing the status doesn't.
    if text.trim_start().starts_with('<') {
        return String::new();
    }
    let printable = text.chars().map(|c| if c.is_control() { ' ' } else { c });
    let short: String = printable.take(200).collect();
    short.trim().to_owned()
}

fn json<T: DeserializeOwned>(url: &str, body: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|source| Error::Json { url: url.to_owned(), source })
}

fn read(url: &str, mut response: Response<Body>, limit: u64) -> Result<Vec<u8>, Error> {
    let body = response.body_mut().with_config().limit(limit).read_to_vec();
    body.map_err(|e| match e {
        ureq::Error::BodyExceedsLimit(limit) => Error::TooLarge { url: url.to_owned(), limit },
        e => Error::http(url, e),
    })
}
