//! What `--json` prints.

use serde::Serialize;

use loreroll_core::model::AnchoredThread;
use loreroll_core::{ENGINE_REVISION, Error, SCHEMA_VERSION};

use crate::Failure;

/// A thread that was brought in, with the version numbers of what produced it.
#[derive(Serialize)]
struct Opened<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// Says so when an older copy stood in for the archive's.
    loaded: Loaded<'a>,
    thread: &'a AnchoredThread,
}

#[derive(Serialize)]
struct Loaded<'a> {
    error: &'a Option<String>,
}

/// Why a thread could not be brought in.
#[derive(Serialize)]
pub struct Refused {
    pub kind: &'static str,
    pub message: String,
    /// Status the archive answered with, when it answered.
    pub status: Option<u16>,
    /// Seconds the archive asked to be left alone for, when it said.
    pub retry_after: Option<u64>,
}

/// The thread as one JSON document.
pub fn opened(thread: &AnchoredThread, error: &Option<String>) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&Opened {
        schema_version: SCHEMA_VERSION,
        engine_revision: ENGINE_REVISION,
        loaded: Loaded { error },
        thread,
    })
}

/// The failure as one JSON document.
pub fn refused(failure: &Failure) -> serde_json::Result<String> {
    let refused = match failure {
        Failure::Core(Error::Backoff {
            status,
            retry_after,
            ..
        }) => Refused {
            kind: "backoff",
            message: failure.to_string(),
            status: Some(*status),
            retry_after: *retry_after,
        },
        Failure::Core(error) => Refused {
            kind: kind(error),
            message: error.to_string(),
            status: None,
            retry_after: None,
        },
        Failure::Io(error) => Refused {
            kind: "io",
            message: error.to_string(),
            status: None,
            retry_after: None,
        },
    };
    serde_json::to_string(&refused)
}

fn kind(error: &Error) -> &'static str {
    match error {
        Error::EmptyThread => "empty_thread",
        Error::TooLarge { .. } => "too_large",
        Error::Io { .. } => "io",
        Error::Backoff { .. } => "backoff",
        Error::InvalidLocator { .. } => "invalid_locator",
        Error::Fetch { .. } => "fetch",
        Error::State { .. } => "state",
        Error::Branch { .. } => "branch",
        Error::Command { .. } => "command",
    }
}
