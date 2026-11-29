mod disk_cache;
#[cfg(feature = "fake-transport")]
pub mod fake;
mod log;
pub mod open_library;
mod rate_limited_client;
mod response_file;
mod transport;

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use eyre::WrapErr;
use http::HeaderValue;

use crate::disk_cache::DiskCache;
use crate::log::CallLog;
pub use crate::log::{CallHistory, CallRecord, Outcome};
use crate::open_library::OpenLibrary;
use crate::rate_limited_client::RateLimitedClient;
pub use crate::transport::{BoxFuture, ReqwestTransport, Transport};

/// Identifies scorarium to the sources.
///
/// Some APIs change their rate limits based on whether there's contact info in the User-Agent
#[derive(Clone, Debug)]
pub struct UserAgent {
    pub app: String,
    pub version: String,
    /// Optional but recommended; some APIs give increased rate limits when it's provided
    pub contact: Option<String>,
}

impl UserAgent {
    /// Identify this build of scorarium, with an optional contact
    pub fn new(contact: Option<&str>) -> Self {
        Self {
            app: "scorarium".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            contact: contact.map(str::to_string),
        }
    }

    /// `{app}/{version}` or `{app}/{version} ({contact})`
    pub fn header(&self) -> eyre::Result<HeaderValue> {
        let value = match &self.contact {
            Some(contact) => format!("{}/{} ({contact})", self.app, self.version),
            None => format!("{}/{}", self.app, self.version),
        };
        HeaderValue::from_str(&value).wrap_err_with(|| format!("Invalid User-Agent: {value}"))
    }
}

/// How a request is scheduled
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// Interactive requests are pushed to the front of the queue, and are never retried. They're
    /// meant for interactive use-cases.
    ///
    /// Any queued interactive requests that haven't been started yet will be canceled. The
    /// assumption is that interactive requests are for progressive refinement of the same query,
    /// and the caller only wants responses for an in-flight request, and the latest request, and no
    /// requests in between.
    Interactive,
    /// Background requests are pushed to the back of the queue, and are retried with backoff if the
    /// source is rate limiting us or unhealthy.
    Background,
}

/// One page of the records that matched a search
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchResults<T> {
    pub hits: Vec<T>,
    /// The number of records that matched before `offset` and `limit` applied
    pub total: usize,
}

impl<T> Default for SearchResults<T> {
    fn default() -> Self {
        SearchResults {
            hits: Vec::new(),
            total: 0,
        }
    }
}

/// A metadata API that the client talks to
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The Open Library API
    OpenLibrary,
}

impl Source {
    /// Get the display name
    pub fn name(self) -> &'static str {
        match self {
            Source::OpenLibrary => "Open Library",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Source::OpenLibrary => "openlibrary",
        };
        f.write_str(text)
    }
}

impl FromStr for Source {
    type Err = eyre::Report;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "openlibrary" => Ok(Source::OpenLibrary),
            _ => Err(eyre::eyre!("unknown source {text:?}")),
        }
    }
}

/// What one API source is doing right now
#[derive(Clone, Debug)]
pub struct SourceStatus {
    /// The source's display name
    pub source: &'static str,
    pub queued: usize,
    pub in_flight: bool,
    /// If a source has been paused for rate limiting, how much longer it's been paused for
    pub paused_for: Option<Duration>,
    /// What caused the pause
    pub paused_by: Option<Outcome>,
}

/// The handle every source client is reached through.
pub struct Client {
    log: Arc<CallLog>,
    open_library: RateLimitedClient,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Start building a client that identifies itself to the sources with `user_agent`.
    pub fn builder(user_agent: UserAgent) -> ClientBuilder {
        ClientBuilder {
            user_agent,
            transport: None,
            cache_dir: None,
        }
    }

    /// What each source is doing right now
    pub fn status(&self) -> Vec<SourceStatus> {
        vec![self.open_library.status()]
    }

    /// How well the sources have been doing
    pub fn call_history(&self) -> CallHistory {
        self.log.history()
    }

    /// Get an API client for [Open Library](https://openlibrary.org)
    pub fn open_library(&self) -> OpenLibrary<'_> {
        OpenLibrary::new(&self.open_library)
    }
}

/// Configures a [Client] before it is built.
pub struct ClientBuilder {
    user_agent: UserAgent,
    transport: Option<Arc<dyn Transport>>,
    cache_dir: Option<PathBuf>,
}

impl fmt::Debug for ClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientBuilder").finish_non_exhaustive()
    }
}

impl ClientBuilder {
    /// Send every request through `transport` instead of a [ReqwestTransport].
    pub fn transport(mut self, transport: impl Transport + 'static) -> ClientBuilder {
        self.transport = Some(Arc::new(transport));
        self
    }

    /// Cache responses in `dir`. A client without a cache directory sends every request to its
    /// transport.
    pub fn cache_dir(mut self, dir: impl Into<PathBuf>) -> ClientBuilder {
        self.cache_dir = Some(dir.into());
        self
    }

    /// Build the client.
    pub fn build(self) -> eyre::Result<Client> {
        let transport = match self.transport {
            Some(transport) => transport,
            None => Arc::new(ReqwestTransport::new(&self.user_agent)?),
        };
        let log = Arc::new(CallLog::default());
        let cache = match self.cache_dir {
            Some(dir) => Some(Arc::new(DiskCache::open(dir, log.clone())?)),
            None => None,
        };
        Ok(Client {
            open_library: RateLimitedClient::spawn(
                Source::OpenLibrary.name(),
                transport,
                open_library::limits(&self.user_agent),
                cache,
                log.clone(),
            ),
            log,
        })
    }
}
