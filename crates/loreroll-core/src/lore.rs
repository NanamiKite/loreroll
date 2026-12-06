//! Threads brought in from a public-inbox instance or from a file, and the local copy of them.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::anchor::anchor_thread;
use crate::mail::{clean_msgid, parse_mbox};
use crate::model::{AnchoredThread, LoreLocator, MsgId, ThreadOrigin};
use crate::series::Thread;
use crate::{ENGINE_REVISION, Error, LimitExceeded, MAX_THREAD_BYTES, SCHEMA_VERSION, explain_io};

/// The public-inbox instance behind lore.kernel.org.
pub const DEFAULT_BASE_URL: &str = "https://lore.kernel.org";
/// The inbox of that instance that has every list.
pub const DEFAULT_INBOX: &str = "all";
/// How long the archive's last word on a cached copy holds before it is asked again.
pub const COOLDOWN: Duration = Duration::from_secs(15 * 60);
/// The pause kept between one request to the archive ending and the next starting.
pub const PACE: Duration = Duration::from_millis(500);
/// How long the archive is left alone when it asks for a pause without saying for how long.
pub const BACKOFF: Duration = Duration::from_secs(15 * 60);

/// What this program calls itself to the archive. Whoever runs a public service reads it to
/// find out who is talking to them.
const USER_AGENT: &str = concat!(
    "loreroll/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/NanamiKite/loreroll)"
);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// File name of the index from Message-ID to the cache entry of the thread holding it.
const INDEX: &str = "msgid_index.json";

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

/// The one way to the archive. A process keeps one client and sends every request through it:
/// they go out one at a time, [`PACE`] apart, under a `User-Agent` that names this program, and
/// stop as soon as the archive asks for a pause. Nothing here retries.
pub struct LoreClient {
    /// Never proxied: a proxy from the environment sits on another machine and cannot see
    /// this one.
    local: ureq::Agent,
    proxied: Option<ureq::Agent>,
    gate: Gate,
    /// The archive asked for a pause: the status it sent, and until when it is left alone.
    pause: Mutex<Option<(u16, Instant)>>,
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
            proxied: ureq::Proxy::try_from_env().map(|proxy| agent(Some(proxy))),
            gate: Gate::default(),
            pause: Mutex::new(None),
        }
    }

    /// The pause the archive asked for, while it is still on: its status and the time left.
    pub fn pause(&self) -> Option<(u16, Duration)> {
        let (status, until) = (*self.pause.lock().unwrap_or_else(PoisonError::into_inner))?;
        let left = until.checked_duration_since(Instant::now())?;
        Some((status, left))
    }

    fn get(&self, url: &str, condition: &Condition) -> Result<Answer, Error> {
        // While the pause is on, the archive is not reached at all.
        if let Some((status, left)) = self.pause() {
            return Err(Error::Backoff {
                url: url.to_string(),
                status,
                retry_after: Some(left.as_secs()),
            });
        }
        let turn = self.gate.enter();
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
        let fetch = |message: String| Error::Fetch {
            url: url.to_string(),
            message,
        };
        let answer = match request.call() {
            Ok(mut response) => match response.status().as_u16() {
                304 => Ok(Answer::Unchanged),
                200 => Ok(Answer::Stream(response)),
                status @ (429 | 503) => {
                    let wait = retry_after(response.headers_mut());
                    let now = Instant::now();
                    let until = now.checked_add(wait).unwrap_or(now + BACKOFF);
                    *self.pause.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some((status, until));
                    Err(Error::Backoff {
                        url: url.to_string(),
                        status,
                        retry_after: Some(wait.as_secs()),
                    })
                }
                status => Err(fetch(format!("HTTP {status}"))),
            },
            Err(error) => Err(fetch(error.to_string())),
        };
        self.gate.leave();
        drop(turn);
        answer
    }

    fn agent_for(&self, url: &str) -> &ureq::Agent {
        match &self.proxied {
            Some(proxied) if !is_loopback(url) => proxied,
            _ => &self.local,
        }
    }
}

fn agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    ureq::Agent::config_builder()
        // The builder would otherwise pick a proxy up from the environment on its own.
        .proxy(proxy)
        .user_agent(USER_AGENT)
        // The status is read here: the headers of a refusal carry `Retry-After`.
        .http_status_as_error(false)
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
    fn enter(&self) -> MutexGuard<'_, ()> {
        let turn = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let last_end = *self.last_end.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wait) =
            last_end.and_then(|end| (end + PACE).checked_duration_since(Instant::now()))
        {
            std::thread::sleep(wait);
        }
        turn
    }

    fn leave(&self) {
        *self.last_end.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
    }
}

/// What a conditional request came back with.
enum Answer {
    /// The archive answered `304 Not Modified`.
    Unchanged,
    Stream(ureq::http::Response<ureq::Body>),
}

/// For how long the archive asked to be left alone: `Retry-After`, as a number of seconds or as
/// an HTTP date, and [`BACKOFF`] when it says nothing usable.
fn retry_after(headers: &ureq::http::HeaderMap) -> Duration {
    let Some(value) = headers
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
    else {
        return BACKOFF;
    };
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Duration::from_secs(secs);
    }
    httpdate::parse_http_date(value)
        .ok()
        .and_then(|at| at.duration_since(SystemTime::now()).ok())
        .unwrap_or(BACKOFF)
}

fn condition_of(headers: &ureq::http::HeaderMap) -> Condition {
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
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// Reads a thread address: a URL into a public-inbox instance, or a bare Message-ID.
pub fn parse_locator(input: &str) -> Result<LoreLocator, Error> {
    let input = input.trim();
    let invalid = || Error::InvalidLocator {
        input: input.to_string(),
    };
    if let Some((scheme, rest)) = input.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let mut inbox = None;
        let mut msgid = None;
        for segment in path
            .split(['/', '?', '#'])
            .filter(|segment| !segment.is_empty())
        {
            // The instance also answers `/r/<Message-ID>`, which names no inbox.
            if let Some(id) = msgid_in(segment) {
                msgid = Some(id);
                break;
            }
            if inbox.is_none() && segment != "r" {
                inbox = Some(segment.to_string());
            }
        }
        return msgid
            .map(|msgid| LoreLocator {
                base_url: format!(
                    "{}://{}",
                    scheme.to_ascii_lowercase(),
                    authority.to_ascii_lowercase()
                ),
                inbox: inbox.unwrap_or_else(|| DEFAULT_INBOX.to_string()),
                msgid,
            })
            .ok_or_else(invalid);
    }
    // Without a scheme, anything with a path in it is not a Message-ID.
    let msgid = msgid_in(input).filter(|_| !input.contains('/'));
    msgid
        .map(|msgid| LoreLocator {
            base_url: DEFAULT_BASE_URL.to_string(),
            inbox: DEFAULT_INBOX.to_string(),
            msgid,
        })
        .ok_or_else(invalid)
}

/// The Message-ID in a path segment or on its own. A Message-ID always carries an `@`: the name
/// of an inbox and a `T` do not. In a URL its characters may arrive percent-encoded.
fn msgid_in(text: &str) -> Option<MsgId> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        rest = after;
        if first == b'%' {
            let digits = std::str::from_utf8(rest.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(digits, 16).ok()?);
            rest = &rest[2..];
        } else {
            bytes.push(first);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    clean_msgid(&text).filter(|id| id.as_str().contains('@'))
}

impl LoreLocator {
    /// Where the archive serves the whole thread, as a gzip-compressed mbox.
    pub fn thread_url(&self) -> String {
        let mut msgid = String::with_capacity(self.msgid.as_str().len());
        for byte in self.msgid.as_str().bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~@+=:".contains(&byte) {
                msgid.push(byte as char);
            } else {
                msgid.push_str(&format!("%{byte:02X}"));
            }
        }
        format!(
            "{}/{}/{msgid}/t.mbox.gz",
            self.base_url.trim_end_matches('/'),
            self.inbox.trim_matches('/')
        )
    }
}

/// The local copy of threads, in one directory. Everything in it can be built again from the
/// archive, so a missing or damaged file only makes a thread a cache miss.
pub struct Cache {
    root: PathBuf,
}

impl Cache {
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The user's cache directory, on platforms that have one.
    pub fn user() -> Option<Self> {
        dirs::cache_dir().map(|dir| Self::at(dir.join("loreroll")))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn file(&self, kind: &str, key: &str, extension: &str) -> PathBuf {
        self.root.join(kind).join(format!("{key}.{extension}"))
    }

    fn entry(&self, locator: &LoreLocator) -> Entry {
        let index = self.root.join(INDEX);
        let known = read_json::<BTreeMap<String, String>>(&index)
            .and_then(|index| index.get(&qualified(locator, &locator.msgid)).cloned());
        let key = known.unwrap_or_else(|| key(locator));
        let meta = read_json(&self.file("meta", &key, "json"));
        Entry { key, meta }
    }

    /// Serves a cached thread, and decodes its mail again only when the stored parse is not
    /// one this build can read.
    fn serve(
        &self,
        entry: &Entry,
        meta: &Meta,
        report: &mut dyn FnMut(Stage),
    ) -> Result<AnchoredThread, Error> {
        let stored = self.file("parsed", &entry.key, "bin");
        if meta
            .parsed
            .as_ref()
            .is_some_and(|parsed| parsed.current(&meta.blob_sha256))
            && let Some(thread) = read_postcard::<AnchoredThread>(&stored)
        {
            return Ok(thread);
        }
        report(Stage::Decoding);
        let mbox = self.file("mbox", &entry.key, "mbox.gz");
        let file = File::open(&mbox).map_err(|error| explain_io(error, "cached thread"))?;
        let thread = Thread::new(parse_mbox(decoded(file)?)?)?;
        report(Stage::Placing);
        let thread = anchor_thread(&thread, ThreadOrigin::Lore(meta.locator.clone()));
        if let Ok(bytes) = postcard::to_stdvec(&thread) {
            let _ = self.write(&stored, &bytes);
        }
        Ok(thread)
    }

    /// Keeps a fetched thread, the parse made of it, and the Message-IDs it holds. A cache that
    /// cannot be written to is no reason to fail: the thread is loaded all the same.
    fn store(
        &self,
        blob: NamedTempFile,
        hash: &str,
        validators: &Condition,
        thread: &AnchoredThread,
        msgids: &[MsgId],
    ) {
        let ThreadOrigin::Lore(address) = &thread.origin else {
            return;
        };
        let key = key(address);
        let meta = Meta {
            locator: address.clone(),
            etag: validators.etag.clone(),
            last_modified: validators.last_modified.clone(),
            fetched_at: now(),
            blob_sha256: hash.to_string(),
            parsed: Some(Parsed {
                blob_sha256: hash.to_string(),
                engine_revision: ENGINE_REVISION,
                schema_version: SCHEMA_VERSION,
            }),
        };
        let _ = (|| -> io::Result<()> {
            fs::create_dir_all(self.root.join("mbox"))?;
            blob.persist(self.file("mbox", &key, "mbox.gz"))?;
            self.write(
                &self.file("parsed", &key, "bin"),
                &postcard::to_stdvec(thread).map_err(io::Error::other)?,
            )?;
            self.write(
                &self.file("meta", &key, "json"),
                &serde_json::to_vec(&meta).map_err(io::Error::other)?,
            )?;
            let path = self.root.join(INDEX);
            let mut index: BTreeMap<String, String> = read_json(&path).unwrap_or_default();
            for msgid in msgids {
                index.insert(qualified(address, msgid), key.clone());
            }
            self.write(
                &path,
                &serde_json::to_vec(&index).map_err(io::Error::other)?,
            )?;
            Ok(())
        })();
    }

    /// Replaces the file in one step, so that a reader never sees half of one.
    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
        Ok(())
    }
}

#[derive(Clone)]
struct Entry {
    key: String,
    meta: Option<Meta>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Meta {
    /// The thread's address, with the Message-ID of its first mail.
    locator: LoreLocator,
    etag: Option<String>,
    last_modified: Option<String>,
    /// When the archive last confirmed this copy, as unix seconds.
    fetched_at: u64,
    /// SHA-256 of the compressed thread as the archive served it.
    blob_sha256: String,
    /// The parse stored for the thread.
    parsed: Option<Parsed>,
}

impl Meta {
    fn validators(&self) -> Condition {
        Condition {
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
        }
    }

    /// Whether the archive's last word on this copy is still within [`COOLDOWN`].
    fn fresh(&self) -> bool {
        Duration::from_secs(now().saturating_sub(self.fetched_at)) < COOLDOWN
    }
}

/// What a stored parse was made of. The thread is parsed again whenever any of it changes.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Parsed {
    blob_sha256: String,
    engine_revision: u32,
    schema_version: u16,
}

impl Parsed {
    fn current(&self, blob_sha256: &str) -> bool {
        self.blob_sha256 == blob_sha256
            && self.engine_revision == ENGINE_REVISION
            && self.schema_version == SCHEMA_VERSION
    }
}

/// Brings a thread in from wherever its bytes are and places its replies. `report` hears of
/// each stage as it starts.
///
/// A thread the cache holds is not asked about again while the archive's last word on it is
/// [`COOLDOWN`] old, unless `revalidate` is [`Revalidate::Always`]. When the archive cannot be
/// asked, or asks for a pause, the cached copy is returned with the reason in
/// [`LoadInfo::error`].
pub fn load(
    client: &LoreClient,
    source: &ThreadOrigin,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<(AnchoredThread, LoadInfo), Error> {
    match source {
        ThreadOrigin::Lore(locator) => from_lore(client, locator, cache, revalidate, report),
        ThreadOrigin::File { path } => {
            let file = File::open(path).map_err(|error| explain_io(error, path))?;
            build(decoded(file)?, source.clone(), report)
        }
        ThreadOrigin::Stdin => build(decoded(io::stdin().lock())?, source.clone(), report),
    }
}

fn from_lore(
    client: &LoreClient,
    locator: &LoreLocator,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<(AnchoredThread, LoadInfo), Error> {
    let url = locator.thread_url();
    let mut cached = cache.map(|cache| cache.entry(locator));
    let meta = cached.as_ref().and_then(|entry| entry.meta.as_ref());
    // A copy the archive confirmed a moment ago is served without asking again.
    if revalidate == Revalidate::WhenStale && meta.is_some_and(Meta::fresh) {
        report(Stage::UpToDate);
        return from_cache(cache, cached, &url, report, LoadInfo::default());
    }
    report(Stage::Fetching {
        revalidating: meta.is_some(),
    });
    let condition = meta.map_or_else(Condition::default, Meta::validators);
    match client.get(&url, &condition) {
        Ok(Answer::Unchanged) => {
            report(Stage::UpToDate);
            confirmed(cache, cached.as_mut());
            from_cache(cache, cached, &url, report, LoadInfo::default())
        }
        Ok(Answer::Stream(mut response)) => {
            let headers = response.headers();
            if headers
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/html"))
            {
                return Err(Error::Fetch {
                    url: url.clone(),
                    message: "the archive answered with a web page instead of the thread"
                        .to_string(),
                });
            }
            let validators = condition_of(headers);
            // The body is written out before anything is made of it: a thread the archive
            // sends again unchanged is not decoded a second time.
            let dir = cache.map_or_else(std::env::temp_dir, |cache| cache.root.join("mbox"));
            let mut blob = NamedTempFile::new_in(&dir)
                .or_else(|_| NamedTempFile::new_in(std::env::temp_dir()))
                .map_err(|error| explain_io(error, "thread"))?;
            let hash = hash_into(response.body_mut().as_reader(), blob.as_file_mut())
                .map_err(|error| explain_io(error, "thread"))?;
            if meta.is_some_and(|meta| meta.blob_sha256 == hash) {
                // The archive sent the thread again although it did not change.
                drop(blob);
                report(Stage::UpToDate);
                confirmed(cache, cached.as_mut());
                return from_cache(cache, cached, &url, report, LoadInfo::default());
            }
            report(Stage::Decoding);
            let file = blob.reopen().map_err(|error| explain_io(error, "thread"))?;
            let thread = Thread::new(parse_mbox(decoded(file)?)?)?;
            report(Stage::Placing);
            let msgids: Vec<MsgId> = thread.mails.iter().map(|mail| mail.msgid.clone()).collect();
            let origin = LoreLocator {
                msgid: thread.root.clone(),
                ..locator.clone()
            };
            let thread = anchor_thread(&thread, ThreadOrigin::Lore(origin));
            if let Some(cache) = cache {
                cache.store(blob, &hash, &validators, &thread, &msgids);
            }
            Ok((thread, LoadInfo::default()))
        }
        Err(error) => {
            // The archive is unreachable or asked for a pause: its copy from the last time
            // does until it is back.
            if cached.as_ref().is_some_and(|entry| entry.meta.is_some()) {
                return from_cache(
                    cache,
                    cached,
                    &url,
                    report,
                    LoadInfo {
                        error: Some(error.to_string()),
                    },
                );
            }
            Err(error)
        }
    }
}

/// Serves the thread out of the cache. There has to be one: the archive is only ever asked to
/// confirm a copy that exists.
fn from_cache(
    cache: Option<&Cache>,
    entry: Option<Entry>,
    url: &str,
    report: &mut dyn FnMut(Stage),
    info: LoadInfo,
) -> Result<(AnchoredThread, LoadInfo), Error> {
    let lost = || Error::Fetch {
        url: url.to_string(),
        message: "the archive reports the cached copy as current, but the cache holds none"
            .to_string(),
    };
    let entry = entry.ok_or_else(lost)?;
    let meta = entry.meta.clone().ok_or_else(lost)?;
    let cache = cache.ok_or_else(lost)?;
    cache
        .serve(&entry, &meta, report)
        .map(|thread| (thread, info))
}

/// Records that the archive confirmed the cached copy just now.
fn confirmed(cache: Option<&Cache>, entry: Option<&mut Entry>) {
    let Some(entry) = entry else {
        return;
    };
    let Some(meta) = entry.meta.as_mut() else {
        return;
    };
    meta.fetched_at = now();
    let Some(cache) = cache else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec(&entry.meta) {
        let _ = cache.write(&cache.file("meta", &entry.key, "json"), &bytes);
    }
}

fn build(
    reader: Box<dyn BufRead>,
    origin: ThreadOrigin,
    report: &mut dyn FnMut(Stage),
) -> Result<(AnchoredThread, LoadInfo), Error> {
    report(Stage::Decoding);
    let thread = Thread::new(parse_mbox(reader)?)?;
    report(Stage::Placing);
    Ok((anchor_thread(&thread, origin), LoadInfo::default()))
}

/// Wraps the reader in a gzip decoder when the thread arrives compressed, as the archive and
/// `mbox.gz` files send it.
fn decoded(reader: impl Read + 'static) -> Result<Box<dyn BufRead>, Error> {
    let mut reader = BufReader::new(reader);
    let compressed = reader
        .fill_buf()
        .map_err(|error| explain_io(error, "thread"))?;
    Ok(if compressed.starts_with(&[0x1f, 0x8b]) {
        Box::new(BufReader::new(GzDecoder::new(reader)))
    } else {
        Box::new(reader)
    })
}

/// Copies the body into `out` and returns the SHA-256 of everything that went through.
fn hash_into(mut body: impl Read, mut out: impl Write) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let len = body.read(&mut buffer)?;
        if len == 0 {
            return Ok(format!("{:x}", hasher.finalize()));
        }
        // Nothing that fits the size limit once decompressed is this large compressed, and an
        // endless body must not fill the disk.
        total += len as u64;
        if total > MAX_THREAD_BYTES {
            return Err(io::Error::other(LimitExceeded));
        }
        hasher.update(&buffer[..len]);
        out.write_all(&buffer[..len])?;
    }
}

fn key(locator: &LoreLocator) -> String {
    let digest = format!(
        "{:x}",
        Sha256::digest(qualified(locator, &locator.msgid).as_bytes())
    );
    digest[..32].to_string()
}

/// A Message-ID together with the inbox that holds its thread, so that the same identifier on
/// two instances stays two threads.
fn qualified(locator: &LoreLocator, msgid: &MsgId) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}",
        locator.base_url.trim_end_matches('/'),
        locator.inbox,
        msgid
    )
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn read_postcard<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    fs::read(path)
        .ok()
        .and_then(|bytes| postcard::from_bytes(&bytes).ok())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locator(input: &str) -> (String, String, String) {
        let found = parse_locator(input).expect("locator parses");
        (found.base_url, found.inbox, found.msgid.to_string())
    }

    #[test]
    fn urls_and_bare_message_ids_name_the_same_thread() {
        const MSGID: &str = "20261118-324f82bd41-usb-gadget-1@mail.sdu.edu.cn";
        let expected = (
            "https://lore.kernel.org".to_string(),
            "all".to_string(),
            MSGID.to_string(),
        );
        for input in [
            format!("https://lore.kernel.org/all/{MSGID}/T/#u"),
            format!("https://lore.kernel.org/all/{MSGID}/"),
            format!("https://lore.kernel.org/all/{MSGID}/t.mbox.gz"),
            format!("https://lore.kernel.org/r/{MSGID}"),
            format!("https://LORE.kernel.org/all/{MSGID}/raw"),
            format!("<{MSGID}>"),
            MSGID.to_string(),
            format!("  {MSGID}  "),
        ] {
            assert_eq!(locator(&input), expected, "{input}");
        }
        assert_eq!(
            locator("https://lore.kernel.org/git/20260101120000.1234567-1-a@b.org/T/"),
            (
                "https://lore.kernel.org".to_string(),
                "git".to_string(),
                "20260101120000.1234567-1-a@b.org".to_string()
            )
        );
        // A `+` that a link percent-encodes is still the `+` of the Message-ID.
        assert_eq!(
            locator("https://lore.kernel.org/all/a%2Bb@example.org/").2,
            "a+b@example.org"
        );
    }

    #[test]
    fn what_names_no_thread_is_rejected() {
        for input in [
            "",
            "not-a-message-id",
            "git/20260101120000.1234567-1-a@b.org",
            "https://lore.kernel.org/all/",
            "https://lore.kernel.org/all/%zz@example.org/",
        ] {
            assert!(
                matches!(parse_locator(input), Err(Error::InvalidLocator { .. })),
                "{input}"
            );
        }
    }

    #[test]
    fn the_thread_url_keeps_what_the_archive_expects_and_encodes_the_rest() {
        let plain = parse_locator("20260101120000.1234567-1-a@b.org").expect("locator parses");
        assert_eq!(
            plain.thread_url(),
            "https://lore.kernel.org/all/20260101120000.1234567-1-a@b.org/t.mbox.gz"
        );
        let odd = LoreLocator {
            base_url: "https://lore.example.org/".to_string(),
            inbox: "git".to_string(),
            msgid: MsgId::new("a b/c+d@example.org"),
        };
        assert_eq!(
            odd.thread_url(),
            "https://lore.example.org/git/a%20b%2Fc+d@example.org/t.mbox.gz"
        );
    }

    #[test]
    fn only_this_machines_addresses_are_reached_directly() {
        for url in [
            "http://127.0.0.1:8080/all/a@b/t.mbox.gz",
            "http://localhost/all/a@b/t.mbox.gz",
            "http://[::1]:8080/all/a@b/t.mbox.gz",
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
    fn retry_after_is_read_as_seconds_or_as_a_date() {
        let headers = |value: Option<&str>| {
            let mut headers = ureq::http::HeaderMap::new();
            if let Some(value) = value {
                headers.insert("retry-after", value.parse().expect("header value"));
            }
            headers
        };
        assert_eq!(retry_after(&headers(Some("120"))), Duration::from_secs(120));
        assert_eq!(retry_after(&headers(Some(" 30 "))), Duration::from_secs(30));
        let soon = SystemTime::now() + Duration::from_secs(90);
        let date = httpdate::fmt_http_date(soon);
        let parsed = retry_after(&headers(Some(&date)));
        assert!(
            (Duration::from_secs(89)..=Duration::from_secs(91)).contains(&parsed),
            "{parsed:?}"
        );
        assert_eq!(retry_after(&headers(Some("later"))), BACKOFF);
        assert_eq!(retry_after(&headers(None)), BACKOFF);
    }
}
