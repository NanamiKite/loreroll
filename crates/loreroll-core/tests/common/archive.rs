//! An archive on this machine standing in for lore.kernel.org: nothing in the suite
//! reaches lore.kernel.org.
// A stand-in that cannot be built fails its test right there.
#![allow(dead_code)]
#![allow(clippy::expect_used)]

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
