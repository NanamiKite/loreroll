//! The immutable text that review replies are placed against.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{DiffLineId, MsgId};

/// One version of a patch series, as sent to the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesSnapshot {
    /// Cover letter, or the first patch when the series was sent without one.
    pub root: MsgId,
    /// `change-id` trailer of the cover letter, as b4 writes it, or Gerrit's `Change-Id`; absent
    /// when the series carries neither. A series sent without a cover letter says it on its
    /// first patch instead.
    pub change_id: Option<String>,
    /// `base-commit` trailer of the cover letter: the commit the series was made against.
    /// Absent when the series does not say.
    pub base_commit: Option<String>,
    /// 1 unless the subject tag says `[PATCH vN …]`.
    pub version: u32,
    /// `m` from `[PATCH n/m]`.
    pub expected_patches: u32,
    /// Subject without its `[PATCH …]` tag.
    pub subject: String,
    /// Ascending [`PatchSnapshot::patch_no`], shorter than `expected_patches` when the thread
    /// is incomplete.
    pub patches: Vec<PatchSnapshot>,
    /// Trailers addressed to the whole series: the cover letter's own, then those given in reply.
    pub trailers: Vec<Trailer>,
}

/// One patch, together with everything the thread said about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchSnapshot {
    /// Number from `[PATCH n/m]`, starting at 1. It is not a position in a list: a thread
    /// missing `[PATCH 1/3]` still has its third patch at `patch_no == 3`.
    pub patch_no: u16,
    pub msgid: MsgId,
    /// Subject without its `[PATCH …]` tag.
    pub subject: String,
    pub author: Arc<str>,
    /// `Date` header as unix seconds; absent when it does not parse.
    pub date: Option<i64>,
    /// Commit message, one entry per line.
    pub message: Vec<String>,
    /// Text between the first `---` and the diff.
    pub notes: Vec<String>,
    /// The patch's own trailers, then those given in reply to it. [`Trailer::from_msgid`] tells
    /// the two apart: a patch's own trailer names the patch mail itself.
    pub trailers: Vec<Trailer>,
    pub files: Vec<DiffFile>,
}

/// A trailer collected from a mail, kept next to the text it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trailer {
    /// Tag as written, e.g. `Reviewed-by`.
    pub tag: String,
    /// Everything after the colon.
    pub value: String,
    /// Mail carrying the trailer.
    pub from_msgid: MsgId,
    /// Author of that mail.
    pub author: Arc<str>,
}

/// One file's change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    /// Path after the change; the path before it for a deletion.
    pub path: String,
    /// Path before the change, set when it differs from `path`.
    pub old_path: Option<String>,
    pub status: FileStatus,
    /// No hunks: the content is not text.
    pub binary: bool,
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

/// One `@@` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    /// Whatever follows the second `@@`.
    pub section: Option<String>,
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub id: DiffLineId,
    pub kind: LineKind,
    /// Text without its sigil.
    pub text: String,
    /// Line number in the file before the change; absent for an added line.
    pub old_no: Option<u32>,
    /// Line number in the file after the change; absent for a removed line.
    pub new_no: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Added,
    Removed,
}
