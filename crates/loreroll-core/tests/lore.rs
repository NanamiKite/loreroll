//! The archive replaced by a server on this machine: nothing in the suite reaches
//! lore.kernel.org.

#[allow(dead_code)]
mod common;

#[allow(clippy::expect_used)]
mod archive {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    /// What the archive answers a request with.
    #[derive(Clone)]
    pub enum Reply {
        /// Nothing at all: the connection is closed.
        Gone,
        /// A web page, as an instance sends to clients it does not know.
        Page,
        Thread {
            body: Vec<u8>,
            etag: Option<&'static str>,
            last_modified: Option<&'static str>,
            /// Whether the validators a request carries are honoured with `304 Not Modified`.
            conditional: bool,
        },
        Busy {
            status: u16,
            retry_after: Option<&'static str>,
        },
        /// A redirect to `to`, where `then` answers.
        Moved { to: String, then: Box<Reply> },
        /// `304 Not Modified`, whatever the request carries.
        Unchanged,
    }

    /// One request as the archive saw it.
    #[derive(Debug, Clone)]
    pub struct Seen {
        pub agent: Option<String>,
        pub path: String,
        pub if_none_match: Option<String>,
        pub if_modified_since: Option<String>,
        pub at: Instant,
    }

    pub struct Archive {
        reply: Mutex<Reply>,
        seen: Mutex<Vec<Seen>>,
    }

    impl Archive {
        /// The requests so far, oldest first.
        pub fn seen(&self) -> Vec<Seen> {
            self.seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }

        /// What the next request is answered with.
        pub fn answer(&self, reply: Reply) {
            *self
                .reply
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = reply;
        }
    }

    /// Serves one request per connection until the process ends. Returns the archive and the
    /// base URL it answers under.
    pub fn start(reply: Reply) -> (Arc<Archive>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
        let base = format!(
            "http://{}",
            listener.local_addr().expect("the local address")
        );
        let archive = Arc::new(Archive {
            reply: Mutex::new(reply),
            seen: Mutex::new(Vec::new()),
        });
        let served = Arc::clone(&archive);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("a clonable stream"));
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    let Some(len) = reader.read_line(&mut line).ok() else {
                        break;
                    };
                    if len == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                if head.is_empty() {
                    continue;
                }
                let seen = served.request(&head);
                let reply = served
                    .reply
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                answer(&mut stream, &reply, &seen);
            }
        });
        (archive, base)
    }

    impl Archive {
        fn request(&self, head: &str) -> Seen {
            let header = |name: &str| {
                head.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case(name)
                        .then(|| value.trim().to_string())
                })
            };
            let seen = Seen {
                agent: header("user-agent"),
                path: head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or_default()
                    .to_string(),
                if_none_match: header("if-none-match"),
                if_modified_since: header("if-modified-since"),
                at: Instant::now(),
            };
            self.seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(seen.clone());
            seen
        }
    }

    fn answer(stream: &mut TcpStream, reply: &Reply, seen: &Seen) {
        let carried =
            |sent: &Option<String>, mine: Option<&str>| mine.is_some() && sent.as_deref() == mine;
        let (status, headers, body): (u16, Vec<(&str, String)>, &[u8]) = match reply {
            Reply::Gone => return,
            Reply::Page => (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_string())],
                b"<html>checking your browser</html>",
            ),
            Reply::Busy {
                status,
                retry_after,
            } => (
                *status,
                retry_after
                    .map(|after| vec![("Retry-After", after.to_string())])
                    .unwrap_or_default(),
                b"",
            ),
            Reply::Unchanged => (304, Vec::new(), b""),
            Reply::Moved { to, .. } if seen.path != *to => {
                (301, vec![("Location", to.to_string())], b"")
            }
            Reply::Moved { then, .. } => {
                answer(stream, then, seen);
                return;
            }
            Reply::Thread {
                body,
                etag,
                last_modified,
                conditional,
            } => {
                let confirmed = *conditional
                    && (carried(&seen.if_none_match, *etag)
                        || carried(&seen.if_modified_since, *last_modified));
                let mut headers = Vec::new();
                if confirmed {
                    (304, headers, b"")
                } else {
                    headers.push(("Content-Type", "application/gzip".to_string()));
                    if let Some(etag) = etag {
                        headers.push(("ETag", etag.to_string()));
                    }
                    if let Some(since) = last_modified {
                        headers.push(("Last-Modified", since.to_string()));
                    }
                    (200, headers, body.as_slice())
                }
            }
        };
        let reason = match status {
            200 => "OK",
            301 => "Moved Permanently",
            304 => "Not Modified",
            429 => "Too Many Requests",
            _ => "Service Unavailable",
        };
        let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        if status != 304 {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(body);
        let _ = stream.flush();
    }
}

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use archive::Reply;
use common::{mail, mbox, text};
use loreroll_core::Error;
use loreroll_core::lore::{
    Cache, LoadInfo, LoreClient, PACE, Revalidate, Stage, load, parse_locator,
};
use loreroll_core::model::{AnchorConfidence, AnchorReason, AnchorTarget, ThreadOrigin};

const PATCH: &str = "p1@example.org";
const REPLY: &str = "r1@example.org";
const DATE: &str = "Sun, 06 Dec 2026 10:00:00 GMT";
const V1: &str = "\"v1\"";
const V2: &str = "\"v2\"";
const USER_AGENT: &str = concat!(
    "loreroll/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/NanamiKite/loreroll)"
);

/// A two-mail thread: a patch, and a reply with one inline comment that says `comment`.
fn thread_bytes(comment: &str) -> Vec<u8> {
    mbox(&[
        mail(
            &[
                ("From", "Dev <dev@example.org>"),
                ("Subject", "[PATCH] frobnicator: check the return value"),
                ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
                ("Message-ID", "<p1@example.org>"),
            ],
            &text(&[
                "Check what frob_enable() returns.",
                "---",
                " a.c | 4 +++-",
                "diff --git a/a.c b/a.c",
                "--- a/a.c",
                "+++ b/a.c",
                "@@ -1,2 +1,5 @@",
                "+\tint ret = frob_enable(f);",
                "+\tif (ret)",
                "+\t\treturn ret;",
                " \treturn 0;",
                " }",
            ]),
        ),
        mail(
            &[
                ("From", "Rev <rev@example.org>"),
                ("Subject", "Re: [PATCH] frobnicator: check the return value"),
                ("Date", "Thu, 01 Jan 1970 00:03:00 +0000"),
                ("Message-ID", "<r1@example.org>"),
                ("In-Reply-To", "<p1@example.org>"),
            ],
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> +\tif (ret)",
                "> +\t\treturn ret;",
                comment,
            ]),
        ),
    ])
    .into_bytes()
}

#[allow(clippy::expect_used)]
fn gzipped(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(bytes).expect("memory takes the thread");
    encoder.finish().expect("memory takes the thread")
}

fn thread(comment: &str, etag: Option<&'static str>, conditional: bool) -> Reply {
    Reply::Thread {
        body: gzipped(&thread_bytes(comment)),
        etag,
        last_modified: None,
        conditional,
    }
}

#[derive(Debug)]
struct Opened {
    thread: loreroll_core::model::AnchoredThread,
    info: LoadInfo,
    stages: Vec<Stage>,
}

impl Opened {
    /// The comment of the reply, and where it sits.
    fn placed(&self) -> (&AnchorTarget, AnchorConfidence, &str) {
        assert_eq!(self.thread.comments.len(), 1);
        let comment = &self.thread.comments[0];
        (
            comment.anchor.target(),
            comment.anchor.confidence(),
            &comment.text,
        )
    }
}

#[allow(clippy::expect_used)]
/// The id of the added line with this text, as the loaded thread numbered it.
fn line_of(opened: &Opened, path: &str, text: &str) -> AnchorTarget {
    opened
        .thread
        .series
        .iter()
        .flat_map(|series| &series.patches)
        .flat_map(|patch| &patch.files)
        .filter(|file| file.path == path)
        .flat_map(|file| &file.hunks)
        .flat_map(|hunk| &hunk.lines)
        .find(|line| line.text == text)
        .map(|line| AnchorTarget::Line {
            series: 0,
            patch_no: 1,
            path: path.to_string(),
            line: line.id,
        })
        .expect("the line is in the patch")
}

fn open(
    client: &LoreClient,
    base: &str,
    cache: Option<&Cache>,
    msgid: &str,
    revalidate: Revalidate,
) -> Result<Opened, Error> {
    let locator = parse_locator(&format!("{base}/all/{msgid}"))?;
    let mut stages = Vec::new();
    let (thread, info) = load(
        client,
        &ThreadOrigin::Lore(locator),
        cache,
        revalidate,
        &mut |stage| stages.push(stage),
    )?;
    Ok(Opened {
        thread,
        info,
        stages,
    })
}

#[allow(clippy::expect_used)]
fn cached(cache: &Cache, kind: &str) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(cache.root().join(kind))
        .expect("the cache keeps a directory per kind")
        .map(|entry| entry.expect("a readable entry").path())
        .collect()
}

#[allow(clippy::expect_used)]
/// Makes every cached copy older than the cooldown, as a session days later would find it.
fn age_the_copies(cache: &Cache) {
    for path in cached(cache, "meta") {
        let bytes = std::fs::read(&path).expect("the description is read");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&bytes).expect("the description is JSON");
        meta["fetched_at"] = 0.into();
        std::fs::write(path, serde_json::to_vec(&meta).expect("JSON")).expect("it is written back");
    }
}

#[test]
fn a_cold_open_fetches_the_thread_and_keeps_a_copy() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());

    let opened = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread loads");

    assert_eq!(
        opened.stages,
        [
            Stage::Fetching {
                revalidating: false
            },
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(opened.info, LoadInfo::default());
    let (target, confidence, text) = opened.placed();
    assert_eq!(text, "Needs a comment.");
    assert_eq!(confidence, AnchorConfidence::High);
    assert_eq!(*target, line_of(&opened, "a.c", "\t\treturn ret;"));
    assert_eq!(
        opened.thread.origin,
        ThreadOrigin::Lore(parse_locator(&format!("{base}/all/{PATCH}")).expect("locator"))
    );
    let seen = archive.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].agent.as_deref(), Some(USER_AGENT));
    assert_eq!(seen[0].if_none_match, None);
    for kind in ["meta", "mbox", "parsed"] {
        assert_eq!(cached(&cache, kind).len(), 1, "{kind}");
    }
}

#[test]
fn a_confirmed_copy_is_served_without_asking_again() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread loads");

    // Another process, another client: only the cache is shared.
    let opened = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread loads");

    assert_eq!(opened.stages, [Stage::UpToDate]);
    assert_eq!(opened.placed().2, "Needs a comment.");
    assert_eq!(archive.seen().len(), 1);
}

#[test]
fn a_stale_copy_is_asked_about_and_taken_as_current() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    age_the_copies(&cache);

    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    assert_eq!(
        opened.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    let seen = archive.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].if_none_match.as_deref(), Some(V1));
    // The archive's word starts the cooldown again.
    let again =
        open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(again.stages, [Stage::UpToDate]);
    assert_eq!(archive.seen().len(), 2);
}

#[test]
fn a_forced_refresh_sends_what_the_archive_told_the_cache_and_understands_the_answer() {
    let (archive, base) = archive::start(Reply::Thread {
        body: gzipped(&thread_bytes("Needs a comment.")),
        etag: Some(V1),
        last_modified: Some(DATE),
        conditional: true,
    });
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::Always).expect("the thread loads");

    assert_eq!(
        opened.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    let seen = archive.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].if_none_match.as_deref(), Some(V1));
    assert_eq!(seen[1].if_modified_since.as_deref(), Some(DATE));
}

#[test]
fn a_changed_thread_is_fetched_and_placed_again() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    archive.answer(thread("Changed since.", Some(V2), true));

    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::Always).expect("the thread loads");

    assert_eq!(
        opened.stages,
        [
            Stage::Fetching { revalidating: true },
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(opened.placed().2, "Changed since.");
    // The copy in the cache is the new one, and so is the validator it carries.
    let again =
        open(&client, &base, Some(&cache), PATCH, Revalidate::Always).expect("the thread loads");
    assert_eq!(again.placed().2, "Changed since.");
    let seen = archive.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[2].if_none_match.as_deref(), Some(V2));
}

#[test]
fn the_same_bytes_are_not_decoded_again_when_the_archive_names_no_validators() {
    // lore.kernel.org sends a thread with neither an `ETag` nor a `Last-Modified`.
    let (archive, base) = archive::start(thread("Needs a comment.", None, false));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::Always).expect("the thread loads");

    assert_eq!(
        opened.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    let seen = archive.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].if_none_match, None);
    assert_eq!(opened.placed().2, "Needs a comment.");
}

#[test]
fn an_unreachable_archive_leaves_the_cached_copy_in_use() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    archive.answer(Reply::Gone);

    let opened = open(&client, &base, Some(&cache), PATCH, Revalidate::Always)
        .expect("the cached copy does");

    assert_eq!(
        opened.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    assert!(opened.info.error.is_some());
    assert_eq!(opened.placed().2, "Needs a comment.");

    let nowhere = open(&client, &base, None, PATCH, Revalidate::Always);
    assert!(matches!(nowhere, Err(Error::Fetch { .. })), "{nowhere:?}");
}

#[test]
fn a_reply_message_id_opens_the_thread_it_is_in() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    let opened =
        open(&client, &base, Some(&cache), REPLY, Revalidate::Always).expect("the thread loads");

    assert_eq!(
        opened.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    // Both addresses lead to the one copy of the thread.
    assert_eq!(cached(&cache, "mbox").len(), 1);
    assert_eq!(archive.seen().len(), 2);
}

#[test]
fn a_damaged_cache_file_only_means_more_work() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    // A parse that cannot be read: the stored mail is decoded again, and the archive is
    // not asked.
    std::fs::write(&cached(&cache, "parsed")[0], b"not a parse").expect("the parse is replaced");
    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(
        opened.stages,
        [Stage::UpToDate, Stage::Decoding, Stage::Placing]
    );
    assert_eq!(archive.seen().len(), 1);

    // An index that cannot be read: the address of the first mail still finds the thread,
    // and any other address fetches it again and rebuilds the index.
    std::fs::write(cache.root().join("msgid_index.json"), b"{ not json")
        .expect("the index is replaced");
    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(opened.stages, [Stage::UpToDate]);
    let opened =
        open(&client, &base, Some(&cache), REPLY, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(
        opened.stages,
        [
            Stage::Fetching {
                revalidating: false
            },
            Stage::Decoding,
            Stage::Placing
        ]
    );
    let opened =
        open(&client, &base, Some(&cache), REPLY, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(opened.stages, [Stage::UpToDate]);
    assert_eq!(cached(&cache, "mbox").len(), 1);

    // A description that cannot be read: the thread is fetched again.
    std::fs::write(&cached(&cache, "meta")[0], [0xff, 0xfe]).expect("the description is replaced");
    let opened =
        open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    assert_eq!(
        opened.stages,
        [
            Stage::Fetching {
                revalidating: false
            },
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(opened.placed().2, "Needs a comment.");
}

#[test]
fn a_pause_the_archive_asks_for_is_kept() {
    let (archive, base) = archive::start(Reply::Busy {
        status: 503,
        retry_after: Some("120"),
    });
    let client = LoreClient::new();

    let refused = open(&client, &base, None, PATCH, Revalidate::WhenStale)
        .expect_err("nothing is cached to fall back on");

    let url = parse_locator(&format!("{base}/all/{PATCH}"))
        .expect("locator")
        .thread_url();
    assert!(
        matches!(
            &refused,
            Error::Backoff {
                url: at,
                status: 503,
                retry_after: Some(120)
            } if *at == url
        ),
        "{refused}"
    );
    let (status, left) = client.pause().expect("the pause is on");
    assert_eq!(status, 503);
    assert!(
        (Duration::from_secs(100)..=Duration::from_secs(120)).contains(&left),
        "{left:?}"
    );
    // Asking again is refused on this side: the archive is not reached a second time.
    let again =
        open(&client, &base, None, PATCH, Revalidate::Always).expect_err("the pause is still on");
    assert!(
        matches!(again, Error::Backoff { status: 503, .. }),
        "{again}"
    );
    assert_eq!(archive.seen().len(), 1);
}

#[test]
fn a_pause_is_reported_next_to_the_cached_copy() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    archive.answer(Reply::Busy {
        status: 429,
        retry_after: None,
    });

    let opened = open(&client, &base, Some(&cache), PATCH, Revalidate::Always)
        .expect("the cached copy does");

    assert!(
        opened
            .info
            .error
            .as_deref()
            .is_some_and(|error| error.contains("HTTP 429"))
    );
    assert_eq!(opened.placed().2, "Needs a comment.");
    let (_, left) = client.pause().expect("the pause is on");
    assert!(left > Duration::from_secs(14 * 60), "{left:?}");
}

#[test]
fn a_web_page_is_not_taken_for_a_thread() {
    let (_archive, base) = archive::start(Reply::Page);
    let refused = open(
        &LoreClient::new(),
        &base,
        None,
        PATCH,
        Revalidate::WhenStale,
    )
    .expect_err("a web page is no thread");

    let Error::Fetch { message, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert!(message.contains("web page"), "{message}");
}

#[test]
fn requests_are_spaced() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let client = LoreClient::new();
    open(&client, &base, None, PATCH, Revalidate::Always).expect("the thread loads");
    open(&client, &base, None, PATCH, Revalidate::Always).expect("the thread loads");

    let seen = archive.seen();
    assert_eq!(seen.len(), 2);
    let gap = seen[1].at.duration_since(seen[0].at);
    assert!(gap >= PACE, "{gap:?}");
}

#[test]
fn a_file_is_read_plain_or_compressed_without_the_archive() {
    let (archive, _base) = archive::start(Reply::Gone);
    let client = LoreClient::new();
    let dir = tempfile::tempdir().expect("a directory for fixtures");
    let plain = dir.path().join("thread.mbox");
    std::fs::write(&plain, thread_bytes("Needs a comment.")).expect("the fixture is written");
    let packed = dir.path().join("thread.mbox.gz");
    std::fs::write(&packed, gzipped(&thread_bytes("Needs a comment.")))
        .expect("the fixture is written");

    for path in [plain, packed] {
        let mut stages = Vec::new();
        let (thread, info) = load(
            &client,
            &ThreadOrigin::File {
                path: path.to_string_lossy().into_owned(),
            },
            None,
            Revalidate::WhenStale,
            &mut |stage| stages.push(stage),
        )
        .expect("the file holds a thread");

        assert_eq!(thread.comments[0].text, "Needs a comment.");
        assert_eq!(
            thread.comments[0].anchor.reason(),
            AnchorReason::UniqueQuote
        );
        assert_eq!(info, LoadInfo::default());
        assert_eq!(stages, [Stage::Decoding, Stage::Placing]);
    }
    assert!(archive.seen().is_empty());
}

#[test]
fn stdin_is_read_as_a_thread() {
    const CHILD: &str = "LOREROLL_TEST_THREAD_ON_STDIN";
    if std::env::var_os(CHILD).is_some() {
        let client = LoreClient::new();
        let (thread, _) = load(
            &client,
            &ThreadOrigin::Stdin,
            None,
            Revalidate::WhenStale,
            &mut |_| {},
        )
        .expect("stdin holds a thread");
        println!("{}", thread.comments[0].text);
        return;
    }
    let mut child = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", "stdin_is_read_as_a_thread", "--nocapture"])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the test binary runs again");

    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(&thread_bytes("Needs a comment."))
        .expect("stdin takes the thread");

    let output = child.wait_with_output().expect("the child ends");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Needs a comment."));
}

#[test]
fn a_copy_the_cache_cannot_give_is_fetched_again() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    // The archive confirmed the copy a moment ago, and what is left of it gives no thread.
    std::fs::remove_file(&cached(&cache, "mbox")[0]).expect("the stored mail is removed");
    std::fs::remove_file(&cached(&cache, "parsed")[0]).expect("the parse is removed");
    let opened = open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale)
        .expect("the thread is fetched again");

    // What comes back is the thread the archive confirmed, kept again.
    assert_eq!(
        opened.stages,
        [
            Stage::Fetching { revalidating: true },
            Stage::UpToDate,
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(opened.placed().2, "Needs a comment.");
    // The archive confirms the copy it knows, then sends it in full when asked without the
    // validators.
    let seen = archive.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1].if_none_match.as_deref(), Some(V1));
    assert_eq!(seen[2].if_none_match, None);
    let again = open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale)
        .expect("the thread is in the cache again");
    assert_eq!(again.stages, [Stage::UpToDate]);
}

#[test]
fn a_copy_the_archive_confirms_and_the_cache_cannot_give_is_fetched_again() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    age_the_copies(&cache);
    // The stored mail is no longer what the archive sent, and there is no parse to give
    // instead.
    std::fs::write(&cached(&cache, "mbox")[0], b"not the thread")
        .expect("the stored mail is replaced");
    std::fs::remove_file(&cached(&cache, "parsed")[0]).expect("the parse is removed");

    let opened = open(&client, &base, Some(&cache), PATCH, Revalidate::Always)
        .expect("the thread is fetched again");

    // The archive says its copy is the current one, and is then asked for that copy in
    // full: sent the validators again, it would only say so a second time.
    assert_eq!(
        opened.stages,
        [
            Stage::Fetching { revalidating: true },
            Stage::UpToDate,
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(opened.placed().2, "Needs a comment.");
    let seen = archive.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[1].if_none_match.as_deref(), Some(V1));
    assert_eq!(seen[2].if_none_match, None);
    let again =
        open(&client, &base, Some(&cache), PATCH, Revalidate::Always).expect("the thread loads");
    assert_eq!(
        again.stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    assert_eq!(archive.seen().len(), 4);
}

#[test]
fn a_pause_is_kept_whatever_status_asks_for_it() {
    let (archive, base) = archive::start(Reply::Busy {
        status: 502,
        retry_after: Some("120"),
    });
    let client = LoreClient::new();

    let refused = open(&client, &base, None, PATCH, Revalidate::WhenStale)
        .expect_err("nothing is cached to fall back on");

    assert!(
        matches!(
            &refused,
            Error::Backoff {
                status: 502,
                retry_after: Some(120),
                ..
            }
        ),
        "{refused}"
    );
    let (status, left) = client.pause().expect("the pause is on");
    assert_eq!(status, 502);
    assert!(
        (Duration::from_secs(100)..=Duration::from_secs(120)).contains(&left),
        "{left:?}"
    );
    let again =
        open(&client, &base, None, PATCH, Revalidate::Always).expect_err("the pause is still on");
    assert!(
        matches!(again, Error::Backoff { status: 502, .. }),
        "{again}"
    );
    assert_eq!(archive.seen().len(), 1);
}

#[test]
fn a_redirect_is_followed_like_any_other_request() {
    let (archive, base) = archive::start(Reply::Moved {
        to: format!("/moved/{PATCH}/t.mbox.gz"),
        then: Box::new(thread("Needs a comment.", Some(V1), true)),
    });

    let opened = open(
        &LoreClient::new(),
        &base,
        None,
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread is where the redirect points");

    assert_eq!(opened.placed().2, "Needs a comment.");
    let seen = archive.seen();
    assert_eq!(seen.len(), 2);
    let gap = seen[1].at.duration_since(seen[0].at);
    assert!(gap >= PACE, "{gap:?}");
    assert!(
        seen.iter()
            .all(|seen| seen.agent.as_deref() == Some(USER_AGENT)),
        "every request says who makes it"
    );
    assert_eq!(seen[1].path, format!("/moved/{PATCH}/t.mbox.gz"));
}

#[test]
fn a_redirect_off_the_web_is_not_followed() {
    let (_archive, base) = archive::start(Reply::Moved {
        to: "ftp://elsewhere/thread".to_string(),
        then: Box::new(Reply::Gone),
    });

    let refused = open(
        &LoreClient::new(),
        &base,
        None,
        PATCH,
        Revalidate::WhenStale,
    )
    .expect_err("the web is as far as it goes");

    let Error::Fetch { message, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert!(message.contains("301"), "{message}");
}

#[test]
fn a_not_modified_that_names_nothing_is_no_answer() {
    let (archive, base) = archive::start(Reply::Unchanged);
    let client = LoreClient::new();

    let refused = open(&client, &base, None, PATCH, Revalidate::WhenStale)
        .expect_err("a request with nothing to compare cannot be answered this way");

    let Error::Fetch { message, .. } = &refused else {
        panic!("{refused:?}")
    };
    assert!(message.contains("304"), "{message}");
    assert_eq!(archive.seen().len(), 1, "it is not asked again");
}

#[test]
fn a_confirmed_copy_the_cache_cannot_give_is_asked_for_once_only() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");
    age_the_copies(&cache);
    std::fs::remove_file(&cached(&cache, "mbox")[0]).expect("the stored mail is removed");
    std::fs::remove_file(&cached(&cache, "parsed")[0]).expect("the parse is removed");
    // An archive that answers `304` to a request that carries nothing to compare.
    archive.answer(Reply::Unchanged);

    let mut stages = Vec::new();
    let locator = parse_locator(&format!("{base}/all/{PATCH}")).expect("locator");
    let refused = load(
        &client,
        &ThreadOrigin::Lore(locator),
        Some(&cache),
        Revalidate::Always,
        &mut |stage| stages.push(stage),
    )
    .expect_err("nothing the archive sends is a thread");

    assert!(matches!(&refused, Error::Fetch { .. }), "{refused:?}");
    assert_eq!(
        stages,
        [Stage::Fetching { revalidating: true }, Stage::UpToDate]
    );
    assert_eq!(
        archive.seen().len(),
        3,
        "confirmed once, asked in full once"
    );
}

#[test]
fn a_pause_is_kept_by_the_next_process_to_use_the_cache() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread loads");
    archive.answer(Reply::Busy {
        status: 503,
        retry_after: Some("120"),
    });
    let refused = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::Always,
    )
    .expect("the cached copy does");
    assert!(
        refused.info.error.is_some(),
        "the archive asked for a pause"
    );

    // Another process: it knows nothing of the pause but what the cache says.
    let next = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::Always,
    )
    .expect("the cached copy does");

    assert!(
        next.info
            .error
            .as_deref()
            .is_some_and(|error| error.contains("HTTP 503")),
        "{:?}",
        next.info
    );
    assert_eq!(next.placed().2, "Needs a comment.");
    assert_eq!(archive.seen().len(), 2, "the archive is left alone");

    // The pause is the one archive's: another instance is asked as usual.
    let (other, elsewhere) = archive::start(thread("Needs a comment.", Some(V1), true));
    let there = open(
        &LoreClient::new(),
        &elsewhere,
        Some(&cache),
        PATCH,
        Revalidate::Always,
    )
    .expect("the other instance answers");
    assert_eq!(there.info, LoadInfo::default(), "{:?}", there.info);
    assert_eq!(other.seen().len(), 1);
}

#[test]
fn a_key_that_is_no_key_is_not_joined_into_a_path() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    let index = cache.root().join("msgid_index.json");
    let mut written: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&std::fs::read(&index).expect("the index is read"))
            .expect("the index is JSON");
    let outside = dir.path().join("outside");
    for key in written.values_mut() {
        *key = "../../outside".to_string();
    }
    std::fs::write(&index, serde_json::to_vec(&written).expect("JSON")).expect("it is written");

    let opened = open(&client, &base, Some(&cache), REPLY, Revalidate::WhenStale)
        .expect("a cache that leads out of the cache is no cache");

    // Nothing was read from where the index points, and the thread is fetched again.
    assert_eq!(
        opened.stages,
        [
            Stage::Fetching {
                revalidating: false
            },
            Stage::Decoding,
            Stage::Placing
        ]
    );
    assert_eq!(archive.seen().len(), 2);
    assert!(!outside.exists());
}

#[cfg(unix)]
#[test]
fn an_endless_file_in_the_cache_is_a_miss() {
    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    let client = LoreClient::new();
    open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale).expect("the thread loads");

    // A stored mail that gives no end, and no parse to serve instead of it.
    let stored = &cached(&cache, "mbox")[0];
    std::fs::remove_file(stored).expect("the stored mail is removed");
    std::os::unix::fs::symlink("/dev/zero", stored).expect("the stored mail is replaced");
    std::fs::remove_file(&cached(&cache, "parsed")[0]).expect("the parse is removed");
    let opened = open(&client, &base, Some(&cache), PATCH, Revalidate::WhenStale)
        .expect("the thread is fetched again");

    assert_eq!(opened.placed().2, "Needs a comment.");
    let seen = archive.seen();
    assert_eq!(seen.len(), 3, "confirmed, then sent in full");
}

#[cfg(unix)]
#[test]
fn a_cache_that_takes_no_new_file_is_no_reason_not_to_load_the_thread() {
    use std::os::unix::fs::PermissionsExt;

    /// Gives the directory back its permissions, so that it can be removed.
    struct Writable(std::path::PathBuf);
    impl Drop for Writable {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    let (archive, base) = archive::start(thread("Needs a comment.", Some(V1), true));
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555))
        .expect("the cache is made read-only");
    let _writable_again = Writable(dir.path().to_path_buf());

    let opened = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect("the thread loads all the same");

    assert_eq!(opened.placed().2, "Needs a comment.");
    assert_eq!(archive.seen().len(), 1);
}

#[test]
fn a_pause_longer_than_a_year_is_kept_as_a_year() {
    const YEAR: u64 = 366 * 24 * 60 * 60;
    let (archive, base) = archive::start(Reply::Busy {
        status: 503,
        retry_after: Some("18446744073709551615"),
    });
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::at(dir.path());

    let refused = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::WhenStale,
    )
    .expect_err("nothing is cached to fall back on");

    assert!(
        matches!(
            &refused,
            Error::Backoff {
                retry_after: Some(YEAR),
                ..
            }
        ),
        "{refused}"
    );
    // The next process is kept from the archive for as long, and for no longer.
    let again = open(
        &LoreClient::new(),
        &base,
        Some(&cache),
        PATCH,
        Revalidate::Always,
    )
    .expect_err("the pause is still on");
    let Error::Backoff {
        retry_after: Some(left),
        ..
    } = &again
    else {
        panic!("{again}")
    };
    assert!(*left <= YEAR && *left > YEAR - 5, "{left}");
    assert_eq!(
        archive.seen().len(),
        1,
        "the archive is not reached a second time"
    );
}
