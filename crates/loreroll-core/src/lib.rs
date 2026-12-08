//! Headless review engine for patch series archived on public-inbox.
//!
//! Everything a frontend needs is data. [`model::AnchoredThread`] carries a patch series
//! together with every review reply placed against the line it talks about. The crate never
//! touches a terminal. It asks `git` and `b4` with argument arrays, and only ever to read;
//! what would change anything is an [`model::ActionPlan`], which [`action::execute`] runs as
//! it is written once the person says so. A TUI, a `--json` CLI, an agent and an IDE
//! extension all consume the same values.
//!
//! A thread moves through stages. [`mail`] decodes the mbox into lines with its quoting
//! counted, and [`series`] groups the patch mails into series versions and finds the patch each
//! reply belongs to. [`git`] asks the repository what it holds, [`b4`] asks for what only b4
//! knows of it, [`local`] finds the series b4 keeps on its branches, and [`project`] places a
//! version's comments against the series as the branch holds it now. [`preflight`] has b4
//! check the patches before they are sent and names how a finding is fixed by hand, [`cover`]
//! reads and changes whom the cover letter names, [`send`] has the messages written out to be
//! looked over and spells the commands that would send them, which loreroll never runs, and
//! [`action`] runs what a plan says, with the editor [`editor`] names.
//!
//! Two numbers version what comes out. [`SCHEMA_VERSION`] changes when the JSON shape changes;
//! within one schema version only additive changes are made. [`ENGINE_REVISION`] changes when
//! parsing or anchoring starts producing different output for the same input, which is what
//! derived caches are keyed on.
//!
//! Optional values are always present in what the crate outputs; an absent one is JSON `null`.

use std::fmt;

pub const SCHEMA_VERSION: u16 = 2;
pub const ENGINE_REVISION: u32 = 4;

/// Largest thread accepted once decompressed, in bytes.
pub const MAX_THREAD_BYTES: u64 = 64 * 1024 * 1024;

pub mod action;
pub mod anchor;
pub mod b4;
pub mod checks;
pub mod cover;
pub mod diff;
pub mod editor;
pub mod git;
pub mod local;
pub mod lore;
pub mod mail;
pub mod model;
pub mod preflight;
pub mod project;
pub mod review;
pub mod send;
pub mod series;
pub mod store;
mod text;

use crate::model::MsgId;

/// Signals from a reader that a thread exceeded [`MAX_THREAD_BYTES`].
#[derive(Debug)]
pub struct LimitExceeded;

impl fmt::Display for LimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("thread exceeds the decompressed size limit")
    }
}

impl std::error::Error for LimitExceeded {}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("thread has no messages")]
    EmptyThread,
    #[error("thread is larger than the {limit}-byte limit")]
    TooLarge { limit: u64 },
    #[error("reading {context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
    #[error("fetching {url}: the archive asked for a pause (HTTP {status}){}", retry_after.map_or_else(String::new, |secs| format!(", retry after {secs} s")))]
    Backoff {
        url: String,
        status: u16,
        retry_after: Option<u64>,
    },
    #[error("{input:?} is neither a URL into a public-inbox instance nor a Message-ID")]
    InvalidLocator { input: String },
    #[error("{path}: {message}")]
    State { path: String, message: String },
    #[error("fetching {url}: {message}")]
    Fetch { url: String, message: String },
    #[error("{branch}: {message}")]
    Branch { branch: String, message: String },
    #[error("{command} in {dir}: {message}")]
    Command {
        command: String,
        dir: String,
        status: Option<i32>,
        message: String,
    },
    #[error("the cover letter does not say where the thread of v{version} is")]
    Unrecorded { version: u32 },
    #[error("the thread holds no version {version} of the series")]
    NoVersion { version: u32 },
    #[error("the thread {msgid} is in no cache, and b4 trailers reads it from one")]
    Uncached { msgid: MsgId },
}

/// Names an I/O failure, or reports it as the size limit when that is what it was.
pub(crate) fn explain_io(error: std::io::Error, context: &str) -> Error {
    if error.get_ref().is_some_and(|e| e.is::<LimitExceeded>()) {
        return Error::TooLarge {
            limit: MAX_THREAD_BYTES,
        };
    }
    Error::Io {
        context: context.into(),
        source: error,
    }
}
