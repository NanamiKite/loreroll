//! Parsing quoted diff lines and locking onto quoted file/hunk headers.

use crate::diff::{is_diff_meta, quoted_file, quoted_files, quoted_hunk};
use crate::model::LineKind;
use crate::text;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Text that may name a line of the series.
    Code,
    /// An empty line: it confirms its neighbours but names nothing.
    Blank,
    /// Text was cut out here, so what is below no longer meets the patch line for line.
    Omission,
    /// An attribution, a pasted mail header, or a diff header.
    Skip,
}

pub(super) struct QuoteLine {
    pub(super) text: String,
    /// The `+` or `-` the quote kept in front of the line.
    pub(super) sigil: Option<LineKind>,
    /// The line with its `+` or `-`: the marker may belong to the text, as in a list item
    /// of the commit message.
    pub(super) whole: Option<String>,
    /// Text was cut out in front, so only the end of the line is left.
    pub(super) tail: bool,
    /// No letter, digit or underscore, as in `{` or `};`: such a line confirms, but never alone.
    pub(super) bare: bool,
    pub(super) role: Role,
}

/// The file and the hunk a quoted diff header names.
#[derive(Default, Clone)]
pub(super) struct Lock {
    pub(super) old: Option<String>,
    pub(super) new: Option<String>,
    pub(super) hunk: Option<(u32, u32, u32, u32)>,
}

pub(super) fn read_quote(quoted: &[String]) -> (Vec<QuoteLine>, Vec<(usize, Lock)>) {
    let mut lines = Vec::with_capacity(quoted.len());
    let mut headers = Vec::new();
    for (at, raw) in quoted.iter().enumerate() {
        let raw = raw.trim_end();
        let (sigil, body) = match raw.as_bytes().first() {
            Some(b'+') => (Some(LineKind::Added), &raw[1..]),
            Some(b'-') => (Some(LineKind::Removed), &raw[1..]),
            _ => (None, raw),
        };
        let role = if text::is_attribution(raw) || text::is_header(raw) || is_diff_meta(raw) {
            Role::Skip
        } else if let Some(lock) = read_lock(raw) {
            headers.push((at, lock));
            Role::Skip
        } else if text::is_omission(raw) {
            Role::Omission
        } else {
            Role::Code
        };
        let (tail, body) = match text::without_leading_omission(body) {
            Some(rest) => (true, rest),
            None => (false, body),
        };
        let text = text::normalize(body);
        let role = if text.is_empty() { Role::Blank } else { role };
        lines.push(QuoteLine {
            whole: sigil.is_some().then(|| text::normalize(raw)),
            tail,
            bare: !text.chars().any(|c| c.is_alphanumeric() || c == '_'),
            text,
            sigil,
            role,
        });
    }
    (lines, headers)
}

fn read_lock(line: &str) -> Option<Lock> {
    if let Some((old, new)) = quoted_files(line) {
        return Some(Lock {
            old,
            new,
            hunk: None,
        });
    }
    if let Some(hunk) = quoted_hunk(line) {
        return Some(Lock {
            hunk: Some(hunk),
            ..Lock::default()
        });
    }
    let (old, new) = quoted_file(line)?;
    Some(Lock {
        old,
        new,
        hunk: None,
    })
}

/// The headers quoted above `before`: the nearest file, and the nearest hunk inside it.
pub(super) fn lock_before(headers: &[(usize, Lock)], before: usize) -> Lock {
    let mut hunk = None;
    for (at, header) in headers.iter().rev() {
        if *at >= before {
            continue;
        }
        if header.old.is_some() || header.new.is_some() {
            return Lock {
                old: header.old.clone(),
                new: header.new.clone(),
                hunk,
            };
        }
        hunk = hunk.or(header.hunk);
    }
    Lock {
        hunk,
        ..Lock::default()
    }
}
/// The last line of code the walk confirmed, past the blank lines that may end the quote.
pub(super) fn last_code_hit(hits: &[(usize, u32)], lines: &[QuoteLine]) -> Option<(usize, u32)> {
    hits.iter()
        .rev()
        .find(|&&(at, _)| lines[at].role == Role::Code)
        .copied()
}
