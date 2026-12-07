//! The one client every request to a public-inbox instance goes through, and the rules it keeps.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use crate::Error;
use crate::lore::{BACKOFF, Condition, PACE};

/// The longest pause kept, whatever the archive asks for. What it asks beyond a year is no
/// pause, and must not become one that never ends.
const MAX_PAUSE: Duration = Duration::from_secs(366 * 24 * 60 * 60);

/// What this program calls itself to the archive. Whoever runs a public service reads it to
/// find out who is talking to them.
const USER_AGENT: &str = concat!(
    "loreroll/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/NanamiKite/loreroll)"
);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// How many redirects one request may follow.
const HOPS: usize = 5;

/// The one way to the archive. A process keeps one client and sends every request through it:
/// they go out one at a time, [`PACE`] apart, under a `User-Agent` that names this program, and
/// stop as soon as the archive asks for a pause. Nothing here retries.
pub struct LoreClient {
    /// Never proxied: a proxy from the environment sits on another machine and cannot see
    /// this one.
    local: ureq::Agent,
    proxied: Option<ureq::Agent>,
    gate: Gate,
    /// Each instance that asked for a pause, with the status it sent and until when it is to
    /// be left alone: a pause never covers another instance.
    pauses: Mutex<BTreeMap<String, (u16, Instant)>>,
}

impl Default for LoreClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LoreClient {
    pub fn new() -> Self {
        Self {
            local: agent(None),
            proxied: proxy_from_env().map(|proxy| agent(Some(proxy))),
            gate: Gate::default(),
            pauses: Mutex::new(BTreeMap::new()),
        }
    }

    /// The pause an instance asked for, while it is still on: the status it sent and the time
    /// left. `at` is any address on it.
    pub fn pause(&self, at: &str) -> Option<(u16, Duration)> {
        let pauses = self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        let (status, until) = *pauses.get(&instance(at))?;
        let left = until
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        Some((status, left))
    }

    /// Asks the archive for the thread. A redirect is followed the way any request is: one at
    /// a time, [`PACE`] after the one before, under the rule of the host it goes to.
    pub(super) fn get(&self, url: &str, condition: &Condition) -> Result<Answer<'_>, Error> {
        let mut url = url.to_string();
        for _ in 0..HOPS {
            match self.ask(&url, condition)? {
                Asked::Elsewhere(to) => url = to,
                Asked::Answer(answer) => return Ok(answer),
            }
        }
        Err(Error::Fetch {
            url,
            message: format!("the archive redirects more than {HOPS} times"),
        })
    }

    fn ask(&self, url: &str, condition: &Condition) -> Result<Asked<'_>, Error> {
        let fetch = |message: String| Error::Fetch {
            url: url.to_string(),
            message,
        };
        // While the pause is on, the archive is not reached at all.
        let refused = |(status, left): (u16, Duration)| Error::Backoff {
            url: url.to_string(),
            status,
            retry_after: Some(whole_seconds(left)),
        };
        if let Some(paused) = self.pause(url) {
            return Err(refused(paused));
        }
        let mut turn = self.gate.enter();
        // A pause may have been asked for while this turn waited for the one before it.
        if let Some(paused) = self.pause(url) {
            return Err(refused(paused));
        }
        let mut request = self
            .agent_for(url)
            .get(url)
            // The thread arrives gzip-compressed; transfer encoding on top would hide its bytes.
            .header("Accept-Encoding", "identity");
        if let Some(etag) = &condition.etag {
            request = request.header("If-None-Match", etag);
        }
        if let Some(since) = &condition.last_modified {
            request = request.header("If-Modified-Since", since);
        }
        turn.spent();
        let response = request.call().map_err(|error| fetch(error.to_string()))?;
        let status = response.status().as_u16();
        let backoff = |wait: Duration| Error::Backoff {
            url: url.to_string(),
            status,
            retry_after: Some(wait.as_secs()),
        };
        Ok(match status {
            304 => Asked::Answer(Answer::Unchanged),
            200 => Asked::Answer(Answer::Stream { response, turn }),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|location| redirected(url, location))
                    .ok_or_else(|| fetch(format!("HTTP {status} without a place to go")))?;
                Asked::Elsewhere(location)
            }
            // The archive asks to be left alone, whether or not it says for how long.
            429 | 503 => {
                let wait = pause(response.headers()).unwrap_or(BACKOFF);
                self.halt(url, status, wait);
                return Err(backoff(wait));
            }
            status if let Some(wait) = pause(response.headers()) => {
                self.halt(url, status, wait);
                return Err(backoff(wait));
            }
            status => return Err(fetch(format!("HTTP {status}"))),
        })
    }

    /// Keeps every request to the instance `at` names back for `wait`.
    pub(super) fn halt(&self, at: &str, status: u16, wait: Duration) {
        let now = Instant::now();
        let until = now.checked_add(wait).unwrap_or(now + BACKOFF);
        self.pauses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(instance(at), (status, until));
    }

    fn agent_for(&self, url: &str) -> &ureq::Agent {
        match &self.proxied {
            Some(proxied) if !is_loopback(url) => proxied,
            _ => &self.local,
        }
    }
}

/// The proxy the environment names for the archive. `HTTP_PROXY` alone is not taken: it names
/// a proxy for plain web traffic, and the archive is reached over TLS.
fn proxy_from_env() -> Option<ureq::Proxy> {
    let named = ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    named.then(ureq::Proxy::try_from_env).flatten()
}

fn agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    ureq::Agent::config_builder()
        // The builder would otherwise pick a proxy up from the environment on its own.
        .proxy(proxy)
        .user_agent(USER_AGENT)
        // The status is read here: the headers of a refusal carry `Retry-After`.
        .http_status_as_error(false)
        // A redirect is a request like any other: it goes through the gate, one at a time.
        .max_redirects(0)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build()
        .into()
}

/// Lets one request through at a time, and keeps the next one back until the pause after the
/// one before has passed.
#[derive(Default)]
struct Gate {
    busy: Mutex<()>,
    last_end: Mutex<Option<Instant>>,
}

impl Gate {
    fn enter(&self) -> Turn<'_> {
        let busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let last_end = *self.last_end.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wait) =
            last_end.and_then(|end| (end + PACE).checked_duration_since(Instant::now()))
        {
            std::thread::sleep(wait);
        }
        Turn {
            gate: self,
            _busy: busy,
            spent: false,
        }
    }

    fn leave(&self) {
        *self.last_end.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }
}

/// One turn at the archive. It lasts as long as the answer is read, so that no request goes
/// out while a body is still coming in.
pub(super) struct Turn<'a> {
    gate: &'a Gate,
    _busy: MutexGuard<'a, ()>,
    spent: bool,
}

impl Turn<'_> {
    /// Says that the turn carried a request.
    fn spent(&mut self) {
        self.spent = true;
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if self.spent {
            self.gate.leave();
        }
    }
}

/// What a request came back with.
pub(super) enum Answer<'a> {
    /// The archive answered `304 Not Modified`.
    Unchanged,
    /// The archive answered with the thread. The turn lasts as long as it is read.
    Stream {
        response: ureq::http::Response<ureq::Body>,
        turn: Turn<'a>,
    },
}

/// What one request to the archive came back with.
enum Asked<'a> {
    /// The thread is elsewhere; that is its address.
    Elsewhere(String),
    Answer(Answer<'a>),
}

/// How long the archive asked to be left alone in these headers: `Retry-After`, as a number
/// of seconds or as an HTTP date, and [`BACKOFF`] when what it says cannot be read. `None`
/// when it asks for nothing.
fn pause(headers: &ureq::http::HeaderMap) -> Option<Duration> {
    let value = headers.get("retry-after")?.to_str().ok()?;
    let value = value.trim();
    let asked = match value.parse::<u64>() {
        Ok(secs) => Duration::from_secs(secs),
        // An HTTP date: how long it is until then.
        Err(_) => httpdate::parse_http_date(value)
            .ok()
            .and_then(|at| at.duration_since(SystemTime::now()).ok())
            .unwrap_or(BACKOFF),
    };
    Some(asked.min(MAX_PAUSE))
}

/// The address a redirect names, when it stays on the archive that was asked. A redirect
/// anywhere else is not followed: this program says who it is to the one archive it was asked
/// to reach, and over nothing less protected than it started with.
fn redirected(from: &str, location: &str) -> Option<String> {
    let location = location.trim();
    let (scheme, rest) = from.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if let Some((to_scheme, to_rest)) = location.split_once("://") {
        let to_authority = to_rest.split(['/', '?', '#']).next().unwrap_or(to_rest);
        return same_origin(scheme, authority, to_scheme, to_authority)
            .then(|| location.to_string());
    }
    let path = if location.starts_with('/') {
        location.to_string()
    } else {
        // Relative to the directory of what was asked for.
        let asked = rest.split_once('/').map_or("", |(_, path)| path);
        let directory = asked
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        format!("/{directory}/{location}")
    };
    Some(format!("{scheme}://{authority}{path}"))
}

/// The instance an address is on, as the state file names one: its scheme and its host.
fn instance(at: &str) -> String {
    let Some((scheme, rest)) = at.split_once("://") else {
        return at.trim_end_matches('/').to_string();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    format!("{scheme}://{}", bare(scheme, authority))
}

/// Whether an address is where the request already went, or the same over TLS: the same host
/// and port, and a scheme no weaker.
fn same_origin(scheme: &str, authority: &str, to_scheme: &str, to_authority: &str) -> bool {
    if !matches!(
        (scheme, to_scheme),
        ("http", "http") | ("http", "https") | ("https", "https")
    ) {
        return false;
    }
    bare(scheme, authority) == bare(to_scheme, to_authority)
}

/// The host of an authority, as one host is one host: without who is named in it, and
/// without a port that is the scheme's own.
fn bare(scheme: &str, authority: &str) -> String {
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_ascii_lowercase();
    let default_port = match scheme {
        "http" => ":80",
        "https" => ":443",
        _ => "",
    };
    host.strip_suffix(default_port)
        .map_or_else(|| host.clone(), str::to_string)
}

pub(super) fn condition_of(headers: &ureq::http::HeaderMap) -> Condition {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    };
    Condition {
        etag: header("etag"),
        last_modified: header("last-modified"),
    }
}

/// Whether the URL names this very machine.
fn is_loopback(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = match authority.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or(inside),
        None => authority.split(':').next().unwrap_or(authority),
    };
    host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|address| match address {
            IpAddr::V4(address) => address.is_loopback() || address.is_unspecified(),
            IpAddr::V6(address) => {
                address.is_loopback()
                    || address.is_unspecified()
                    || address
                        .to_ipv4_mapped()
                        .is_some_and(|mapped| mapped.is_loopback())
            }
        })
}

/// A pause in whole seconds, rounded up: what is left of it, not what is whole in it.
fn whole_seconds(left: Duration) -> u64 {
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_machines_addresses_are_reached_directly() {
        for url in [
            "http://127.0.0.1:8080/all/a@b/t.mbox.gz",
            "http://localhost/all/a@b/t.mbox.gz",
            "http://[::1]:8080/all/a@b/t.mbox.gz",
            "http://[::ffff:127.0.0.1]:8080/all/a@b/t.mbox.gz",
            "http://localhost.:8080/all/a@b/t.mbox.gz",
            "http://0.0.0.0:8080/all/a@b/t.mbox.gz",
            "http://user@127.0.0.1/all/a@b/t.mbox.gz",
        ] {
            assert!(is_loopback(url), "{url}");
        }
        for url in [
            "https://lore.kernel.org/all/a@b/t.mbox.gz",
            "http://127.0.0.1.example.org/all/a@b/t.mbox.gz",
            "http://192.168.1.2/all/a@b/t.mbox.gz",
            "lore.kernel.org",
        ] {
            assert!(!is_loopback(url), "{url}");
        }
    }

    #[test]
    fn a_pause_is_read_as_seconds_or_as_a_date() {
        let headers = |value: Option<&str>| {
            let mut headers = ureq::http::HeaderMap::new();
            if let Some(value) = value {
                headers.insert("retry-after", value.parse().expect("header value"));
            }
            headers
        };
        assert_eq!(pause(&headers(Some("120"))), Some(Duration::from_secs(120)));
        assert_eq!(pause(&headers(Some(" 30 "))), Some(Duration::from_secs(30)));
        let soon = SystemTime::now() + Duration::from_secs(90);
        let date = httpdate::fmt_http_date(soon);
        let parsed = pause(&headers(Some(&date))).expect("the date is read");
        assert!(
            (Duration::from_secs(89)..=Duration::from_secs(91)).contains(&parsed),
            "{parsed:?}"
        );
        assert_eq!(
            pause(&headers(Some("later"))),
            Some(BACKOFF),
            "what cannot be read is the longest pause"
        );
        assert_eq!(
            pause(&headers(Some("18446744073709551615"))),
            Some(MAX_PAUSE),
            "a pause past a year is kept as a year"
        );
        assert_eq!(pause(&headers(None)), None);
    }

    #[test]
    fn a_pause_on_one_instance_covers_no_other() {
        assert_eq!(
            instance("https://lore.kernel.org/all/a@b/t.mbox.gz"),
            instance("https://lore.kernel.org/")
        );
        // One host is one instance, however it is spelled.
        for same in [
            "https://lore.kernel.org:443/",
            "https://ada@lore.kernel.org/",
        ] {
            assert_eq!(instance(same), instance("https://lore.kernel.org"));
        }
        assert_ne!(
            instance("https://lore.kernel.org:8443/"),
            instance("https://lore.kernel.org")
        );
        let client = LoreClient::new();
        let (first, second) = ("https://one.example", "https://two.example");
        client.halt(first, 429, Duration::from_secs(60));

        let (status, _) = client
            .pause("https://one.example/all/a@b/t.mbox.gz")
            .expect("the instance that asked is left alone");
        assert_eq!(status, 429);
        assert_eq!(client.pause(second), None, "another is asked as usual");
    }

    #[test]
    fn a_redirect_is_followed_where_the_request_already_went() {
        let asked = "https://lore.kernel.org/all/a@b/t.mbox.gz";
        for (location, to) in [
            (
                "https://lore.kernel.org/all/a@b/t.mbox.gz",
                "https://lore.kernel.org/all/a@b/t.mbox.gz",
            ),
            (
                "https://LORE.kernel.org:443/r/a@b/t.mbox.gz",
                "https://LORE.kernel.org:443/r/a@b/t.mbox.gz",
            ),
            (
                "/all/a@b/t.mbox.gz",
                "https://lore.kernel.org/all/a@b/t.mbox.gz",
            ),
            (
                "../r/a@b/t.mbox.gz",
                "https://lore.kernel.org/all/a@b/../r/a@b/t.mbox.gz",
            ),
        ] {
            assert_eq!(
                redirected(asked, location).as_deref(),
                Some(to),
                "{location}"
            );
        }
        for elsewhere in [
            "http://lore.kernel.org/all/a@b/t.mbox.gz",
            "https://lore.kernel.org:8443/all/a@b/t.mbox.gz",
            "https://elsewhere.org/all/a@b/t.mbox.gz",
            "https://lore.kernel.org@elsewhere.org/all/a@b/t.mbox.gz",
            "ftp://lore.kernel.org/all/a@b/t.mbox.gz",
        ] {
            assert_eq!(redirected(asked, elsewhere), None, "{elsewhere}");
        }
        // The same move over TLS is a step up, and is taken.
        assert_eq!(
            redirected(
                "http://lore.kernel.org/all/a@b/t.mbox.gz",
                "https://lore.kernel.org/all/a@b/t.mbox.gz"
            )
            .as_deref(),
            Some("https://lore.kernel.org/all/a@b/t.mbox.gz")
        );
    }
}
