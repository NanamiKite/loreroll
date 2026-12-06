//! Threads brought in from a public-inbox instance or from a file, and the local copy of them.

use std::time::Duration;

use serde::{Deserialize, Serialize};

mod cache;
mod client;
mod load;
mod locator;

pub use cache::Cache;
pub use client::LoreClient;
pub use load::load;
pub use locator::parse_locator;

/// The public-inbox instance behind lore.kernel.org.
pub const DEFAULT_BASE_URL: &str = "https://lore.kernel.org";
/// The inbox of that instance that has every list.
pub const DEFAULT_INBOX: &str = "all";

/// The instance threads are read from when nothing says which: what the environment's
/// `LORE_BASE_URL` names, when it names one, and else [`DEFAULT_BASE_URL`].
pub fn base_url() -> String {
    std::env::var("LORE_BASE_URL")
        .ok()
        .map(|url| url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

/// How long the archive's last word on a cached copy holds before it is asked again.
pub const COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// The pause kept between one request to the archive ending and the next starting.
pub const PACE: Duration = Duration::from_millis(500);
/// How long the archive is left alone when it asks for a pause without saying for how long.
pub const BACKOFF: Duration = Duration::from_secs(15 * 60);

/// Where loading a thread has got to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// About to ask the archive. `revalidating` is set when a copy is already in the cache and
    /// is only being checked against the archive.
    Fetching { revalidating: bool },
    /// The thread is taken as the archive last confirmed it; nothing was decoded again.
    UpToDate,
    /// Turning the mail into lines.
    Decoding,
    /// Placing the replies against the patches.
    Placing,
}

/// How a thread reached the caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadInfo {
    /// Set when the archive could not be asked and an older copy from the cache was used.
    pub error: Option<String>,
}

/// When a thread that is in the cache may be asked about again.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Revalidate {
    /// Only once the archive's word on the cached copy is [`COOLDOWN`] old.
    #[default]
    WhenStale,
    /// Whatever the cache holds: the user asked for a refresh.
    Always,
}

/// What the cache knows of a resource, sent so that the archive can answer `304 Not Modified`
/// instead of sending it again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Condition {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}
