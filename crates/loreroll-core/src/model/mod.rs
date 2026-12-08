//! Value types shared by every contract type.

use std::fmt;

use serde::{Deserialize, Serialize};

/// RFC 5322 Message-ID without the surrounding angle brackets.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MsgId(Box<str>);

impl MsgId {
    pub fn new(id: impl Into<Box<str>>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for MsgId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Stable identity of one review comment segment within a mail, derived from its cleaned
/// Message-ID, normalized comment text and quoted context, and per-mail duplicate ordinal.
/// Independent of where the anchor or projection engine places the comment.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommentKey(Box<str>);

impl CommentKey {
    pub fn new(key: impl Into<Box<str>>) -> Self {
        Self(key.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for CommentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// 0-based ordinal over every diff line of a thread, in document order: series by ascending
/// version, then patches, files, hunks and lines. Two threads built from the same input give
/// every line the same id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DiffLineId(u32);

impl DiffLineId {
    pub const FIRST: Self = Self(0);

    pub const fn get(self) -> u32 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl From<u32> for DiffLineId {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

/// Address of a thread on a public-inbox instance.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LoreLocator {
    /// Scheme and authority only, without a trailing slash, e.g. `https://lore.kernel.org`.
    pub base_url: String,
    /// Inbox path segment, e.g. `all`.
    pub inbox: String,
    /// Any message of the thread.
    pub msgid: MsgId,
}

/// Where a thread's bytes came from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOrigin {
    Lore(LoreLocator),
    File { path: String },
    Stdin,
}

/// Which part of a patch's prose a line belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageSection {
    /// The commit message.
    Message,
    /// The text between the first `---` and the diff.
    Notes,
}

pub(crate) use self::action::shell_word;
pub use self::action::{ActionPlan, ActionStep, Risk};
pub use self::anchored::{
    Anchor, AnchorConfidence, AnchorReason, AnchorTarget, AnchoredComment, AnchoredThread,
    PatchFallback, PatchLine,
};
pub use self::snapshot::{
    DiffFile, DiffLine, FileStatus, Hunk, LineKind, PatchSnapshot, SeriesSnapshot, Trailer,
};

mod action;
mod anchored;
mod snapshot;
