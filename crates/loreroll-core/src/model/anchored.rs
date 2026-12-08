//! A thread's replies, each placed against what it talks about.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{
    CommentKey, DiffLineId, LoreLocator, MessageSection, MsgId, SeriesSnapshot, ThreadOrigin,
};

/// A patch thread with every review reply anchored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredThread {
    pub origin: ThreadOrigin,
    /// Series by ascending version; the last one is the newest.
    pub series: Vec<SeriesSnapshot>,
    /// Thread order: depth-first from the root, siblings by date.
    pub comments: Vec<AnchoredComment>,
}

impl AnchoredThread {
    /// Whether the thread is the one the archive keeps at `locator`: it was brought in from
    /// there, and from nowhere else. A parse is read back from the cache, where another may
    /// have put any file: it is taken for this thread only once it says so.
    pub fn comes_from(&self, locator: &LoreLocator) -> bool {
        self.origin == ThreadOrigin::Lore(locator.clone())
    }
}

/// One run of new text in a reply, and what it is attached to. A mail yields one
/// `AnchoredComment` per run of text that sits between its quoted blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchoredComment {
    /// Mail carrying the comment.
    pub msgid: MsgId,
    /// 0-based segment ordinal within this mail, in top-to-bottom order.
    pub segment: usize,
    /// Stable identity for this comment segment across anchor/projection changes and shifts
    /// caused by unrelated segments in the same mail.
    pub comment_key: CommentKey,
    pub in_reply_to: Option<MsgId>,
    pub author: Arc<str>,
    /// `Date` header as unix seconds; absent when it does not parse.
    pub date: Option<i64>,
    pub anchor: Anchor,
    /// The new text alone: quoted lines, attribution lines, signatures and trailers are removed.
    pub text: String,
}

/// Where a comment sits, and how sure the engine is that it sits there.
///
/// Confidence and the kind of target move together, and only the constructors of this type
/// produce a pair that does:
///
/// | Confidence | Target                                                     |
/// |------------|------------------------------------------------------------|
/// | High       | [`Line`](AnchorTarget::Line), [`CommitMessageLine`](AnchorTarget::CommitMessageLine) |
/// | Medium     | [`Line`](AnchorTarget::Line), [`CommitMessageLine`](AnchorTarget::CommitMessageLine), [`Hunk`](AnchorTarget::Hunk), [`File`](AnchorTarget::File) |
/// | Low        | [`Patch`](AnchorTarget::Patch), [`Series`](AnchorTarget::Series) |
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    target: AnchorTarget,
    confidence: AnchorConfidence,
    reason: AnchorReason,
}

/// A line of a patch that an anchor can point at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchLine {
    Diff {
        path: String,
        line: DiffLineId,
    },
    Message {
        section: MessageSection,
        line_no: u32,
    },
}

/// Why a comment could not be placed on a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchFallback {
    /// The comment has no quoted text above it.
    TopPosting,
    /// The quoted text matches nothing in the patch.
    QuoteNotFound,
    /// The quoted text occurs in several places and nothing tells them apart.
    AmbiguousQuote,
    /// The quote covers a whole hunk or more than four lines at once.
    QuotedBlock,
}

impl Anchor {
    /// A line the quoted text identifies on its own.
    pub fn high_line(series: u16, patch_no: u16, line: PatchLine) -> Self {
        Self::at_line(
            series,
            patch_no,
            line,
            AnchorConfidence::High,
            AnchorReason::UniqueQuote,
        )
    }

    /// A line picked out by its surroundings alone: review order, or the hunk under discussion.
    pub fn medium_line(series: u16, patch_no: u16, line: PatchLine) -> Self {
        Self::at_line(
            series,
            patch_no,
            line,
            AnchorConfidence::Medium,
            AnchorReason::ResolvedByContext,
        )
    }

    /// A line identified behind a `[...]` marker: the comment may be about text that was cut.
    pub fn truncated_line(series: u16, patch_no: u16, line: PatchLine) -> Self {
        Self::at_line(
            series,
            patch_no,
            line,
            AnchorConfidence::Medium,
            AnchorReason::ContextTruncated,
        )
    }

    /// The quoted text occurs several times, but in one file only.
    pub fn file(series: u16, patch_no: u16, path: impl Into<String>) -> Self {
        Self {
            target: AnchorTarget::File {
                series,
                patch_no,
                path: path.into(),
            },
            confidence: AnchorConfidence::Medium,
            reason: AnchorReason::SameFileAmbiguity,
        }
    }

    /// The quote covers a whole hunk or more than four lines within a single hunk.
    pub fn quoted_hunk(series: u16, patch_no: u16, path: impl Into<String>, hunk: u32) -> Self {
        Self {
            target: AnchorTarget::Hunk {
                series,
                patch_no,
                path: path.into(),
                hunk,
            },
            confidence: AnchorConfidence::Medium,
            reason: AnchorReason::QuotedBlock,
        }
    }

    /// The quote covers a whole hunk or more than four lines in one file.
    pub fn quoted_file(series: u16, patch_no: u16, path: impl Into<String>) -> Self {
        Self {
            target: AnchorTarget::File {
                series,
                patch_no,
                path: path.into(),
            },
            confidence: AnchorConfidence::Medium,
            reason: AnchorReason::QuotedBlock,
        }
    }

    /// Top of the patch: nothing in the comment says which line it is about.
    pub fn patch(series: u16, patch_no: u16, fallback: PatchFallback) -> Self {
        let reason = match fallback {
            PatchFallback::TopPosting => AnchorReason::TopPosting,
            PatchFallback::QuoteNotFound => AnchorReason::QuoteNotFound,
            PatchFallback::AmbiguousQuote => AnchorReason::AmbiguousQuote,
            PatchFallback::QuotedBlock => AnchorReason::QuotedBlock,
        };
        Self {
            target: AnchorTarget::Patch { series, patch_no },
            confidence: AnchorConfidence::Low,
            reason,
        }
    }

    /// The reply belongs to the series as a whole, or the thread holds no patch series at all.
    pub fn series(series: Option<u16>) -> Self {
        Self {
            target: AnchorTarget::Series { series },
            confidence: AnchorConfidence::Low,
            reason: AnchorReason::Unbound,
        }
    }

    /// A reply to an earlier comment: it sits wherever that comment sits.
    pub fn inherited(ancestor: &Anchor) -> Self {
        Self {
            target: ancestor.target.clone(),
            confidence: ancestor.confidence,
            reason: AnchorReason::ReplyToComment,
        }
    }

    /// The same anchor, on a line of another patch: as sure of the line, and for the same
    /// reason. It is for a comment carried from the patch it was sent in to the patch the
    /// branch holds.
    pub fn on_line(&self, series: u16, patch_no: u16, line: PatchLine) -> Self {
        Self::at_line(series, patch_no, line, self.confidence, self.reason)
    }

    fn at_line(
        series: u16,
        patch_no: u16,
        line: PatchLine,
        confidence: AnchorConfidence,
        reason: AnchorReason,
    ) -> Self {
        let target = match line {
            PatchLine::Diff { path, line } => AnchorTarget::Line {
                series,
                patch_no,
                path,
                line,
            },
            PatchLine::Message { section, line_no } => AnchorTarget::CommitMessageLine {
                series,
                patch_no,
                section,
                line_no,
            },
        };
        Self {
            target,
            confidence,
            reason,
        }
    }

    pub fn target(&self) -> &AnchorTarget {
        &self.target
    }

    pub fn confidence(&self) -> AnchorConfidence {
        self.confidence
    }

    pub fn reason(&self) -> AnchorReason {
        self.reason
    }

    /// Whether confidence and target are one of the pairs the type documents.
    pub fn is_valid(&self) -> bool {
        use self::{AnchorConfidence as C, AnchorTarget as T};
        matches!(
            (&self.target, self.confidence),
            (
                T::Line { .. } | T::CommitMessageLine { .. },
                C::High | C::Medium
            ) | (T::Hunk { .. } | T::File { .. }, C::Medium)
                | (T::Patch { .. } | T::Series { .. }, C::Low)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorTarget {
    Line {
        series: u16,
        patch_no: u16,
        path: String,
        line: DiffLineId,
    },
    /// A line of the commit message or of the notes below `---`.
    CommitMessageLine {
        series: u16,
        patch_no: u16,
        section: MessageSection,
        line_no: u32,
    },
    /// A single hunk of a changed file (`hunk` is 0-based within `DiffFile::hunks`).
    Hunk {
        series: u16,
        patch_no: u16,
        path: String,
        hunk: u32,
    },
    File {
        series: u16,
        patch_no: u16,
        path: String,
    },
    Patch {
        series: u16,
        patch_no: u16,
    },
    /// `series` is absent when the thread holds no patch series at all.
    Series {
        series: Option<u16>,
    },
}

/// Ordered from least to most certain, so `min` caps a confidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorConfidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorReason {
    /// The last quoted line itself occurs once in the patch.
    UniqueQuote,
    /// Review order, the hunk under discussion, or neighbouring quoted lines settled it.
    ResolvedByContext,
    /// Inherited from the comment being replied to.
    ReplyToComment,
    /// The quote ends in a `[...]` marker.
    ContextTruncated,
    /// The quote covers a whole hunk or more than four lines at once.
    QuotedBlock,
    /// The quoted text occurs in several places, all within one file.
    SameFileAmbiguity,
    /// The comment has no quoted text above it.
    TopPosting,
    /// The quoted text matches nothing in the patch.
    QuoteNotFound,
    /// The quoted text occurs in several places, in more than one file.
    AmbiguousQuote,
    /// The reply is not attached to any patch.
    Unbound,
}
