//! The local copy of threads, in one directory.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::anchor::anchor_thread;
use crate::lore::load::decoded;
use crate::lore::{COOLDOWN, Condition, Stage};
use crate::mail::parse_mbox;
use crate::model::{AnchoredThread, LoreLocator, MsgId, ThreadOrigin};
use crate::series::Thread;
use crate::{ENGINE_REVISION, MAX_THREAD_BYTES, SCHEMA_VERSION};

/// File name of the index from Message-ID to the cache entry of the thread holding it.
const INDEX: &str = "msgid_index.json";
/// File name of the pauses the archives last asked for, by instance.
const PAUSES: &str = "pause.json";
/// How long a file in the cache goes on being a download that is still coming in. A request
/// is over long before this, and a file is written to all the while it is being filled.
const DOWNLOAD_ALIVE: Duration = Duration::from_secs(10 * 60);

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

    pub(super) fn file(&self, kind: &str, key: &str, extension: &str) -> PathBuf {
        self.root.join(kind).join(format!("{key}.{extension}"))
    }

    pub(super) fn entry(&self, locator: &LoreLocator) -> Entry {
        let index = self.root.join(INDEX);
        let known = read_json::<BTreeMap<String, String>>(&index).and_then(|index| {
            index
                .get(&qualified(locator, &locator.msgid))
                .filter(|key| is_key(key))
                .cloned()
        });
        let key = known.unwrap_or_else(|| key(locator));
        let meta = read_json(&self.file("meta", &key, "json"));
        Entry { key, meta }
    }

    /// Serves a cached thread, decoding its mail again only when the stored parse is not one
    /// this build can read. `None` when the cache cannot: a file that is missing or damaged
    /// is a miss, never an error.
    pub(super) fn serve(
        &self,
        entry: &Entry,
        meta: &Meta,
        report: &mut dyn FnMut(Stage),
    ) -> Option<AnchoredThread> {
        let stored = self.file("parsed", &entry.key, "bin");
        if meta
            .parsed
            .as_ref()
            .is_some_and(|parsed| parsed.current(&meta.blob_sha256))
            && let Some(thread) = read_postcard::<AnchoredThread>(&stored)
        {
            report(Stage::UpToDate);
            return Some(thread);
        }
        // The mail is decoded again from the bytes the archive served, if the cache still
        // holds them whole.
        let blob = read_bounded(&self.file("mbox", &entry.key, "mbox.gz"))?;
        if format!("{:x}", Sha256::digest(&blob)) != meta.blob_sha256 {
            return None;
        }
        report(Stage::UpToDate);
        report(Stage::Decoding);
        let thread = Thread::new(parse_mbox(decoded(Cursor::new(blob)).ok()?).ok()?).ok()?;
        report(Stage::Placing);
        let thread = anchor_thread(&thread, ThreadOrigin::Lore(meta.locator.clone()));
        // The new parse is kept, and said to be current, so that this is not done twice.
        let mut meta = meta.clone();
        meta.parsed = Some(Parsed {
            blob_sha256: meta.blob_sha256.clone(),
            engine_revision: ENGINE_REVISION,
            schema_version: SCHEMA_VERSION,
        });
        if let Ok(bytes) = postcard::to_stdvec(&thread)
            && self.write(&stored, &bytes).is_ok()
            && let Ok(bytes) = serde_json::to_vec(&meta)
        {
            let _ = self.write(&self.file("meta", &entry.key, "json"), &bytes);
        }
        Some(thread)
    }

    /// Keeps a fetched thread, the parse made of it, and the Message-IDs it holds. A cache that
    /// cannot be written to is no reason to fail: the thread is loaded all the same.
    pub(super) fn store(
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

    /// A file in the cache for a thread as it arrives. `Err` when the cache takes no new file:
    /// the thread is then read from a file elsewhere and not kept.
    pub(super) fn stage(&self) -> io::Result<NamedTempFile> {
        let dir = self.root.join("mbox");
        fs::create_dir_all(&dir)?;
        forget_abandoned(&dir);
        NamedTempFile::new_in(&dir)
    }

    /// The pause the instance at `base_url` asked the last process it refused, while it is
    /// still on.
    pub(super) fn paused(&self, base_url: &str) -> Option<(u16, Duration)> {
        let pauses: Pauses = read_json(&self.root.join(PAUSES))?;
        let pause = pauses.0.get(&instance(base_url))?;
        Some((
            pause.status,
            Duration::from_millis(pause.until.saturating_sub(now_millis())),
        ))
    }

    /// Writes the pause down, so that the next process leaves that instance alone as well.
    /// Another instance is not asked about any the less.
    pub(super) fn halt(&self, base_url: &str, status: u16, left: Duration) {
        let path = self.root.join(PAUSES);
        let mut pauses: Pauses = read_json(&path).unwrap_or_default();
        pauses.0.insert(
            instance(base_url),
            Pause {
                status,
                until: now_millis()
                    .saturating_add(u64::try_from(left.as_millis()).unwrap_or(u64::MAX)),
            },
        );
        if let Ok(bytes) = serde_json::to_vec(&pauses) {
            let _ = self.write(&path, &bytes);
        }
    }

    /// Replaces the file in one step, so that a reader never sees half of one.
    pub(super) fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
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
pub(super) struct Entry {
    pub(super) key: String,
    pub(super) meta: Option<Meta>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Meta {
    /// The thread's address, with the Message-ID of its first mail.
    locator: LoreLocator,
    etag: Option<String>,
    last_modified: Option<String>,
    /// When the archive last confirmed this copy, as unix seconds.
    pub(super) fetched_at: u64,
    /// SHA-256 of the compressed thread as the archive served it.
    pub(super) blob_sha256: String,
    /// The parse stored for the thread.
    parsed: Option<Parsed>,
}

impl Meta {
    pub(super) fn validators(&self) -> Condition {
        Condition {
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
        }
    }

    /// Whether the archive's last word on this copy is still within [`COOLDOWN`].
    pub(super) fn fresh(&self) -> bool {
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

/// Whether this is a key as the cache names them. The index is read from disk, and a key is
/// joined into a path: one that is not a key would lead out of the cache.
fn is_key(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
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

/// Deletes the files of downloads that were cut off, as when a session ends mid-download:
/// one that nothing was written to for [`DOWNLOAD_ALIVE`] belongs to no download.
fn forget_abandoned(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let abandoned = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|idle| idle > DOWNLOAD_ALIVE);
        let temporary = entry.file_name().to_string_lossy().starts_with(".tmp");
        if abandoned && temporary {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// The pauses by instance, as `https://lore.kernel.org`.
#[derive(Default, Serialize, Deserialize)]
struct Pauses(BTreeMap<String, Pause>);

#[derive(Serialize, Deserialize)]
struct Pause {
    status: u16,
    /// When the instance is asked again, as unix milliseconds.
    until: u64,
}

/// How an instance is named in the cache's records.
fn instance(base_url: &str) -> String {
    base_url.trim_end_matches('/').to_string()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    read_bounded(path).and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn read_postcard<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    read_bounded(path).and_then(|bytes| postcard::from_bytes(&bytes).ok())
}

/// The file's bytes, when it is no larger than a thread may be. The cache is a directory
/// others may have written to: a file that is endless or damaged is a miss.
fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(
        file.metadata()
            .ok()?
            .len()
            .min(MAX_THREAD_BYTES)
            .min(1 << 20) as usize,
    );
    file.take(MAX_THREAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_THREAD_BYTES).then_some(bytes)
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

pub(super) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}
