//! The local copy of threads, in one directory: the mail of each as the archive sent it, and
//! the parse made of that. [`Store`](crate::store::Store) says what is kept where.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::NamedTempFile;

use crate::anchor::anchor_thread;
use crate::lore::load::decoded;
use crate::lore::{COOLDOWN, Condition, Stage};
use crate::mail::parse_mbox;
use crate::model::{AnchoredThread, LoreLocator, MsgId, ThreadOrigin};
use crate::series::Thread;
use crate::store::{Meta, Parsed, Store, now};
use crate::{Error, MAX_THREAD_BYTES};

/// How long a file in the cache goes on being a download that is still coming in. A request
/// is over long before this, and a file is written to all the while it is being filled.
const DOWNLOAD_ALIVE: Duration = Duration::from_secs(10 * 60);

/// The local copy of threads, in one directory. Everything in it can be built again from the
/// archive, so a missing or damaged file only makes a thread a cache miss.
pub struct Cache {
    root: PathBuf,
    store: Arc<Store>,
}

impl Cache {
    pub fn new(root: impl Into<PathBuf>, store: Store) -> Self {
        Self {
            root: root.into(),
            store: Arc::new(store),
        }
    }

    /// The user's cache directory and state file. `Err` when the state file cannot be opened,
    /// or the platform has no cache directory: without the first no thread is found in the
    /// cache again, no tick is kept and no pause is remembered, and that must be heard.
    pub fn user() -> Result<Self, Error> {
        let store = Store::user()?;
        let root = dirs::cache_dir()
            .ok_or_else(|| Error::State {
                path: String::from("the user's cache directory"),
                message: String::from("this platform has none"),
            })?
            .join("loreroll");
        Ok(Self::new(root, store))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// The state file, for another thread of the program to hold: it is the same file, taken
    /// in turn.
    pub fn shared(&self) -> Arc<Store> {
        Arc::clone(&self.store)
    }

    pub(super) fn file(&self, kind: &str, key: &str, extension: &str) -> PathBuf {
        self.root.join(kind).join(format!("{key}.{extension}"))
    }

    /// What the cache holds of the thread `locator` names: the entry its index knows the
    /// address by, or else the one named after the address itself.
    pub(super) fn entry(&self, locator: &LoreLocator) -> Entry {
        let key = self
            .store
            .thread_holding(locator, &locator.msgid)
            .filter(|key| is_key(key))
            .unwrap_or_else(|| key(locator));
        let meta = self.store.thread(&key);
        Entry { key, meta }
    }

    /// Serves a cached thread, decoding its mail again only when the stored parse is not one
    /// this build can read, is not what the index says was kept, or is of another thread.
    /// `None` when the cache cannot: a file that is missing or damaged is a miss, never an
    /// error.
    pub(super) fn serve(
        &self,
        entry: &Entry,
        meta: &Meta,
        report: &mut dyn FnMut(Stage),
    ) -> Option<AnchoredThread> {
        let stored = self.file("parsed", &entry.key, "bin");
        // The parse is taken for this thread on three counts: the index says it was made of
        // this mail, it hashes to what it did when it was kept, and it says where it came
        // from. The directory is one others write to, and a thread shown that is not the one
        // asked for would be believed.
        if let Some(parsed) = meta
            .parsed
            .as_ref()
            .filter(|parsed| parsed.current(&meta.blob_sha256))
            && let Some(bytes) = read_bounded(&stored)
            && parsed.parse_sha256 == sha256(&bytes)
            && let Ok(thread) = postcard::from_bytes::<AnchoredThread>(&bytes)
            && thread.comes_from(&meta.locator)
        {
            report(Stage::UpToDate);
            return Some(thread);
        }
        // The mail is decoded again from the bytes the archive served, if the cache still
        // holds them whole.
        let blob = read_bounded(&self.file("mbox", &entry.key, "mbox.gz"))?;
        if sha256(&blob) != meta.blob_sha256 {
            return None;
        }
        report(Stage::UpToDate);
        report(Stage::Decoding);
        let thread = Thread::new(parse_mbox(decoded(Cursor::new(blob)).ok()?).ok()?).ok()?;
        report(Stage::Placing);
        let thread = anchor_thread(&thread, ThreadOrigin::Lore(meta.locator.clone()));
        // The new parse is kept, and said to be current, so that this is not done twice.
        if let Ok(parse) = postcard::to_stdvec(&thread)
            && self.write(&stored, &parse).is_ok()
        {
            let _ = self
                .store
                .parsed(&entry.key, &Parsed::of(&meta.blob_sha256, &sha256(&parse)));
        }
        Some(thread)
    }

    /// The mail of the thread `locator` names, as the archive sent it, for a program that
    /// reads a mailbox. `None` when the cache holds no whole copy of it.
    pub fn mbox(&self, locator: &LoreLocator) -> Option<Vec<u8>> {
        let entry = self.entry(locator);
        let blob = read_bounded(&self.file("mbox", &entry.key, "mbox.gz"))?;
        if entry.meta?.blob_sha256 != sha256(&blob) {
            return None;
        }
        let mail = Vec::with_capacity(blob.len().min(1 << 20));
        read_all(decoded(Cursor::new(blob)).ok()?, mail)
    }

    /// Keeps a fetched thread and the parse made of it, and has the index say which
    /// Message-IDs are in it. A cache that cannot be written to is no reason to fail: the
    /// thread is loaded all the same, and the index says nothing of what is not there.
    pub(super) fn keep(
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
        let kept = (|| -> io::Result<Vec<u8>> {
            fs::create_dir_all(self.root.join("mbox"))?;
            blob.persist(self.file("mbox", &key, "mbox.gz"))?;
            let parse = postcard::to_stdvec(thread).map_err(io::Error::other)?;
            self.write(&self.file("parsed", &key, "bin"), &parse)?;
            Ok(parse)
        })();
        if let Ok(parse) = kept {
            let meta = Meta {
                locator: address.clone(),
                etag: validators.etag.clone(),
                last_modified: validators.last_modified.clone(),
                fetched_at: now(),
                blob_sha256: hash.to_string(),
                parsed: Some(Parsed::of(hash, &sha256(&parse))),
            };
            let _ = self.store.keep(&key, &meta, msgids);
        }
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
        self.store.pause(base_url)
    }

    /// Writes the pause down, so that the next process leaves that instance alone as well.
    pub(super) fn halt(&self, base_url: &str, status: u16, left: Duration) {
        let _ = self.store.set_pause(base_url, status, left);
    }

    /// Replaces the file in one step, so that a reader never sees half of one.
    pub(super) fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(dir)?;
        forget_abandoned(dir);
        let mut temp = NamedTempFile::new_in(dir)?;
        temp.write_all(bytes)?;
        temp.persist(path)?;
        Ok(())
    }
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

/// A thread's entry in the cache: the files are named after the key, and `meta` is what the
/// index knows of it.
#[derive(Clone)]
pub(super) struct Entry {
    pub(super) key: String,
    pub(super) meta: Option<Meta>,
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

/// Deletes what a session that was cut off left in `dir`: the file of a download that never
/// finished, or the temporary file of one that was never put in place of what it was to
/// replace. One that nothing was written to for [`DOWNLOAD_ALIVE`] belongs to no work going
/// on.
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

/// The SHA-256 of `bytes`, as the index keeps it.
fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The file's bytes, when it is no larger than a thread may be. The cache is a directory
/// others may have written to: a file that is endless or damaged is a miss.
fn read_bounded(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let bytes = Vec::with_capacity(
        file.metadata()
            .ok()?
            .len()
            .min(MAX_THREAD_BYTES)
            .min(1 << 20) as usize,
    );
    read_all(file, bytes)
}

/// Everything `reader` has, read into `bytes`, when the whole is no larger than a thread may
/// be: one byte more than that says it is larger.
fn read_all(reader: impl Read, mut bytes: Vec<u8>) -> Option<Vec<u8>> {
    reader
        .take(MAX_THREAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_THREAD_BYTES).then_some(bytes)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::fs;
    use std::time::SystemTime;

    use super::*;

    /// A file a session left behind, last written to `older` ago.
    fn left(dir: &Path, name: &str, older: Duration) -> PathBuf {
        let path = dir.join(name);
        fs::File::create(&path)
            .expect("a file is made")
            .set_modified(SystemTime::now() - older)
            .expect("its time is set");
        path
    }

    #[test]
    fn what_a_cut_off_session_left_is_deleted_by_the_next_one_in_every_directory() {
        let kept = tempfile::tempdir().expect("a directory");
        let state = kept.path().join("state");
        let cache = Cache::new(
            kept.path().join("cache"),
            Store::open(&state).expect("the state file opens"),
        );
        let (mail, parsed) = (cache.root.join("mbox"), cache.root.join("parsed"));
        for dir in [&mail, &parsed] {
            fs::create_dir_all(dir).expect("the directory is made");
        }
        let gone = DOWNLOAD_ALIVE + Duration::from_secs(60);
        let stale = [
            left(&mail, ".tmpstale", gone),
            left(&parsed, ".tmpstale", gone),
        ];
        let fresh = [
            left(&mail, ".tmpfresh", Duration::ZERO),
            left(&parsed, ".tmpfresh", Duration::ZERO),
        ];
        // A file of the cache is old, and is no temporary file.
        let thread = left(
            &parsed,
            "0a1b2c3d4e5f60718293a4b5c6d7e8f9.bin",
            8 * Duration::from_secs(24 * 60 * 60),
        );

        drop(cache.stage().expect("a download is staged"));
        cache
            .write(&parsed.join("new.bin"), b"parsed")
            .expect("a file is written");

        for path in stale {
            assert!(!path.exists(), "{} is deleted", path.display());
        }
        for path in fresh {
            assert!(path.exists(), "{} is still being written", path.display());
        }
        assert!(thread.exists(), "{} is kept", thread.display());
    }
}
