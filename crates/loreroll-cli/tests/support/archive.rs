//! An archive on this machine standing in for lore.kernel.org: it answers every path the
//! same way and remembers what it was asked.
// A stand-in that cannot be built fails its test right there.
#![allow(clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use flate2::Compression;
use flate2::write::GzEncoder;

/// Message-ID of the patch in [`thread`](super::mbox::thread).
pub const PATCH: &str = "p1@example.org";

/// `bytes` the way the archive serves a thread.
pub fn gzipped(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).expect("memory takes the thread");
    encoder.finish().expect("memory takes the thread")
}

/// What one request to the archive looked like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The request line, e.g. `GET /all/<msgid>/t.mbox.gz HTTP/1.1`.
    pub line: String,
    /// Header names in lower case, with their values.
    pub headers: Vec<(String, String)>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

/// What the archive answers from now on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The thread, as the archive serves it, with the validator it gives it.
    Thread { body: Vec<u8>, etag: &'static str },
    /// It asks to be left alone for `retry_after` seconds.
    Pause { status: u16, retry_after: u64 },
    /// It closes the connection without a word.
    Closed,
}

/// An archive that answers every path the same way, and remembers what it was asked.
pub struct Archive {
    /// `http://127.0.0.1:<port>`, to put in a thread address.
    pub base_url: String,
    asked: Arc<Mutex<Vec<Request>>>,
    answer: Arc<Mutex<Answer>>,
}

impl Archive {
    pub fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port on this machine");
        let base_url = format!("http://{}", listener.local_addr().expect("its address"));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let answer = Arc::new(Mutex::new(answer));
        let (log, reply) = (Arc::clone(&asked), Arc::clone(&answer));
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &log, &reply);
            }
        });
        Self {
            base_url,
            asked,
            answer,
        }
    }

    /// Every request so far, oldest first.
    pub fn asked(&self) -> Vec<Request> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Answers `answer` from now on.
    pub fn answer(&self, answer: Answer) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = answer;
    }
}

fn serve(mut stream: TcpStream, log: &Mutex<Vec<Request>>, answer: &Mutex<Answer>) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });
    let mut head = String::new();
    if reader.read_line(&mut head).is_err() {
        return;
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if line == "\r\n" => break,
            Ok(_) => {}
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    log.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Request {
            line: head.trim_end().to_string(),
            headers,
        });
    let answer = answer
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let response = match answer {
        Answer::Thread { body, etag } => {
            let unchanged = log
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .last()
                .is_some_and(|ask| ask.header("if-none-match") == Some(etag));
            let status = if unchanged {
                "304 Not Modified"
            } else {
                "200 OK"
            };
            let mut head = format!("HTTP/1.1 {status}\r\nETag: {etag}\r\nConnection: close\r\n");
            if !unchanged {
                head.push_str(&format!(
                    "Content-Type: application/gzip\r\nContent-Length: {}\r\n",
                    body.len()
                ));
            }
            head.push_str("\r\n");
            Some((head, body))
        }
        Answer::Pause {
            status,
            retry_after,
        } => Some((
            format!(
                "HTTP/1.1 {status} Paused\r\nRetry-After: {retry_after}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            ),
            Vec::new(),
        )),
        Answer::Closed => None,
    };
    let Some((head, body)) = response else {
        return;
    };
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}
