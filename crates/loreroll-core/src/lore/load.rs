//! Bringing a thread in from wherever its bytes are, and placing its replies.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::time::Duration;

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::anchor::anchor_thread;
use crate::lore::cache::{Cache, Entry, Meta, now};
use crate::lore::client::{Answer, LoreClient, condition_of};
use crate::lore::{Condition, LoadInfo, Revalidate, Stage};
use crate::mail::parse_mbox;
use crate::model::{AnchoredThread, LoreLocator, MsgId, ThreadOrigin};
use crate::series::Thread;
use crate::{Error, LimitExceeded, MAX_THREAD_BYTES, explain_io};

/// Brings a thread in from wherever its bytes are and places its replies. `report` hears of
/// each stage as it starts.
///
/// A thread read from `Stdin` is read to its end, and a terminal answers a read past the end
/// of its input by waiting: standard input must not be one.
///
/// A thread the cache holds is not asked about again while the archive's last word on it is
/// [`crate::lore::COOLDOWN`] old, unless `revalidate` is [`Revalidate::Always`]. When the archive cannot be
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
    let meta = cached.as_ref().and_then(|entry| entry.meta.clone());
    // A pause the archive asked another process for is kept here too.
    if client.pause().is_none()
        && let Some((status, left)) = cache.and_then(|cache| cache.paused(&locator.base_url))
    {
        client.halt(status, left);
    }
    // A copy the archive confirmed a moment ago is served without asking again.
    if revalidate == Revalidate::WhenStale
        && meta.as_ref().is_some_and(Meta::fresh)
        && let Some((thread, info)) = served(cache, cached.as_ref(), report, LoadInfo::default())
    {
        return Ok((thread, info));
    }
    report(Stage::Fetching {
        revalidating: meta.is_some(),
    });
    // A copy the cache cannot give is asked for in full, whatever the archive says of the old
    // one.
    let mut condition = meta
        .as_ref()
        .map_or_else(Condition::default, Meta::validators);
    // Whether the archive already said the cached copy is the current one.
    let mut confirmed_by_archive = false;
    // The turn lasts until the body has been read.
    let (mut response, validators, _turn) = loop {
        match client.get(&url, &condition) {
            Ok(Answer::Unchanged) => {
                // A request that carries nothing to compare cannot be answered this way, and
                // is not repeated: the archive is saying nothing.
                if condition == Condition::default() {
                    return Err(Error::Fetch {
                        url: url.clone(),
                        message: "the archive answers `304 Not Modified` to a request that carries nothing to compare".to_string(),
                    });
                }
                confirmed(cache, cached.as_mut());
                confirmed_by_archive = true;
                if let Some((thread, info)) =
                    served(cache, cached.as_ref(), report, LoadInfo::default())
                {
                    return Ok((thread, info));
                }
                report(Stage::UpToDate);
                condition = Condition::default();
            }
            Ok(Answer::Stream { response, turn }) => {
                let validators = condition_of(response.headers());
                break (response, validators, turn);
            }
            Err(error) => {
                if let Error::Backoff {
                    status,
                    retry_after: Some(seconds),
                    ..
                } = &error
                    && let Some(cache) = cache
                {
                    cache.halt(&locator.base_url, *status, Duration::from_secs(*seconds));
                }
                // The archive is unreachable or asked for a pause: its copy from the last
                // time does until it is back.
                let info = LoadInfo {
                    error: Some(error.to_string()),
                };
                return match served(cache, cached.as_ref(), report, info) {
                    Some((thread, info)) => Ok((thread, info)),
                    None => Err(error),
                };
            }
        }
    };
    if response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"))
    {
        return Err(Error::Fetch {
            url: url.clone(),
            message: "the archive answered with a web page instead of the thread".to_string(),
        });
    }
    // The body is written out before anything is made of it: a thread the archive sends
    // again unchanged is not decoded a second time. The file is kept in the cache when the
    // cache takes it, so that it stays on the same filesystem as where it ends up. A cache
    // that takes no new file is no reason not to load the thread.
    let file = match cache {
        Some(cache) => cache
            .stage()
            .or_else(|_| NamedTempFile::new_in(std::env::temp_dir())),
        None => NamedTempFile::new_in(std::env::temp_dir()),
    }
    .map_err(|error| explain_io(error, "thread"))?;
    let mut blob = file;
    let hash = hash_into(response.body_mut().as_reader(), blob.as_file_mut())
        .map_err(|error| explain_io(error, "thread"))?;
    let same = meta.as_ref().is_some_and(|meta| meta.blob_sha256 == hash);
    if same {
        confirmed(cache, cached.as_mut());
    }
    // The archive sent the thread again although it did not change. The cache gives its copy
    // when it can; what the archive sent is decoded when it cannot.
    if (same || confirmed_by_archive)
        && let Some((thread, info)) = served(cache, cached.as_ref(), report, LoadInfo::default())
    {
        return Ok((thread, info));
    }
    if same && !confirmed_by_archive {
        report(Stage::UpToDate);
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

/// The thread out of the cache, if the cache holds one it can give.
fn served(
    cache: Option<&Cache>,
    entry: Option<&Entry>,
    report: &mut dyn FnMut(Stage),
    info: LoadInfo,
) -> Option<(AnchoredThread, LoadInfo)> {
    let entry = entry?;
    let thread = cache?.serve(entry, entry.meta.as_ref()?, report)?;
    Some((thread, info))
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
pub(super) fn decoded(reader: impl Read + 'static) -> Result<Box<dyn BufRead>, Error> {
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
