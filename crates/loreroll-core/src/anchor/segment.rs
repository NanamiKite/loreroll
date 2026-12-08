//! Mail segmentation, attribution/trailer stripping, and stable per-segment `CommentKey` identity.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::diff::is_diff_meta;
use crate::mail::{BodyLine, Mail};
use crate::model::{CommentKey, MsgId, Trailer};
use crate::text;

/// Builds the stable `CommentKey` for one comment segment within a mail, updating `seen` to
/// disambiguate identical `(body, quoted)` pairs in the same mail.
pub(super) fn comment_key(
    clean_id: &MsgId,
    quoted: &[String],
    body: &str,
    seen: &mut HashMap<String, usize>,
) -> CommentKey {
    let digest = comment_digest(quoted, body);
    let occ = seen.entry(digest.clone()).or_insert(0);
    let occurrence = *occ;
    *occ += 1;
    CommentKey::new(format!("{clean_id}#{digest}#{occurrence}"))
}
/// Content-addressed digest of one comment segment's normalized prose and quoted context.
/// Deliberately excludes anchor/projection placement and segment ordinal so ticking survives
/// anchor-engine upgrades and unrelated preamble/signature cleanup in the same mail.
fn comment_digest(quoted: &[String], body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"loreroll-comment-v1\0");
    hasher.update(text::normalize(body).as_bytes());
    hasher.update(b"\0");
    let mut first = true;
    for raw in quoted {
        let raw = raw.trim_end();
        if text::is_attribution(raw) || text::is_header(raw) || is_diff_meta(raw) {
            continue;
        }
        let norm = text::normalize(raw);
        if norm.is_empty() {
            continue;
        }
        if !first {
            hasher.update(b"\n");
        }
        first = false;
        hasher.update(norm.as_bytes());
    }
    let bytes = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &bytes[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}
/// The cover letter down to the `---`, one entry per line.
pub(super) fn cover_lines(mail: &Mail) -> Vec<String> {
    mail.body
        .iter()
        .filter(|line| line.depth == 0)
        .take_while(|line| line.text != "---")
        .map(|line| line.text.clone())
        .collect()
}

/// The trailers a mail carries at the very end of its text. They stay in the text, so that a
/// reply can still be placed against them.
pub(super) fn own_trailers(lines: &[String], msgid: &MsgId, author: &Arc<str>) -> Vec<Trailer> {
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(0, |at| at + 1);
    let start = (0..end)
        .rev()
        .take_while(|at| text::split_trailer(&lines[*at]).is_some())
        .last()
        .unwrap_or(end);
    lines[start..end]
        .iter()
        .filter_map(|line| text::split_trailer(line))
        .map(|(tag, value)| Trailer {
            tag: tag.to_string(),
            value: value.to_string(),
            from_msgid: msgid.clone(),
            author: author.clone(),
        })
        .collect()
}
#[derive(Default)]
pub(super) struct Segment {
    /// Lines quoted since the comment before this one.
    pub(super) quoted: Vec<String>,
    /// The reviewer's new text; an empty string is a blank line.
    pub(super) run: Vec<String>,
}

pub(super) fn segments(mail: &Mail, foreign: &HashSet<String>) -> Vec<Segment> {
    let attributions = attribution_mask(&mail.body, foreign);
    let mut segments = vec![Segment::default()];
    let mut in_signature = false;
    for (at, item) in mail.body.iter().enumerate() {
        if item.depth > 0 {
            in_signature = false;
            if has_text(&segments[segments.len() - 1].run) {
                segments.push(Segment::default());
            }
            let last = segments.len() - 1;
            segments[last].quoted.push(item.text.clone());
            continue;
        }
        let line = item.text.trim_end();
        if text::is_signature(line) {
            in_signature = true;
            continue;
        }
        if in_signature {
            continue;
        }
        if text::is_omission(line) {
            // A `[...]` of the reviewer's own cuts the quoted text around it, wherever in
            // the mail it stands.
            if has_text(&segments[segments.len() - 1].run) {
                segments.push(Segment::default());
            }
            let last = segments.len() - 1;
            segments[last].quoted.push(line.to_string());
            continue;
        }
        if attributions[at] || is_machinery(&mail.body, at) {
            // An attribution or a pasted header opens the mail quoted below it, so the text
            // in front of it is a comment of its own.
            if has_text(&segments[segments.len() - 1].run) {
                segments.push(Segment::default());
            }
            continue;
        }
        let last = segments.len() - 1;
        segments[last].run.push(line.to_string());
    }
    segments
}

/// Marks single-line and wrapped attributions standing directly above a quoted block (with at
/// most one blank line between them). Prose with no quoted block beneath it stays untouched.
fn attribution_mask(body: &[BodyLine], foreign: &HashSet<String>) -> Vec<bool> {
    let mut mask = vec![false; body.len()];
    for at in 0..body.len() {
        let starts_quote = if body[at].depth > 0 {
            at == 0 || body[at - 1].depth == 0
        } else {
            (at == 0 || !is_foreign_line(&body[at - 1], foreign))
                && starts_borrowed_quote(&body[at..], foreign)
        };
        if starts_quote {
            mark_attribution_above(body, at, &mut mask);
        }
    }
    mask
}

fn mark_attribution_above(body: &[BodyLine], quote_at: usize, mask: &mut [bool]) {
    let Some(mut end) = quote_at.checked_sub(1) else {
        return;
    };
    if body[end].depth == 0 && body[end].text.trim().is_empty() {
        let Some(above) = end.checked_sub(1) else {
            return;
        };
        end = above;
    }
    let usable = |idx: usize, mask: &[bool]| -> bool {
        let item = &body[idx];
        if item.depth != 0 || mask[idx] {
            return false;
        }
        let line = item.text.trim();
        !line.is_empty()
            && !text::is_signature(line)
            && !text::is_omission(line)
            && !text::is_rule(line)
            && !text::is_forward_marker(line)
            && !text::is_header(line)
    };
    if !usable(end, mask) {
        return;
    }
    let last = body[end].text.trim();
    if !(last.ends_with(':') || last.ends_with('：')) {
        return;
    }
    let joined = |start: usize| -> String {
        body[start..=end]
            .iter()
            .map(|item| item.text.trim())
            .collect::<Vec<_>>()
            .join(" ")
    };
    if text::is_attribution_span(last) {
        let mut start = end;
        if start > 0 && usable(start - 1, mask) {
            let prev = &body[start - 1].text;
            let pull_prev = if text::attribution_starts_incomplete(last) {
                text::is_attribution_opener(prev) || text::is_name_lead(prev)
            } else {
                !text::has_date_or_time(last) && text::is_attribution_opener(prev)
            };
            if pull_prev && text::is_attribution_span(&joined(start - 1)) {
                start -= 1;
            }
        }
        for slot in &mut mask[start..=end] {
            *slot = true;
        }
        return;
    }
    for len in 2..=3 {
        let Some(mut start) = (end + 1).checked_sub(len) else {
            break;
        };
        let all_usable = (start..=end).all(|idx| usable(idx, mask))
            && (start..end).all(|idx| !text::ends_like_sentence(&body[idx].text));
        if !all_usable {
            break;
        }
        let candidate = joined(start);
        if text::is_attribution_span(&candidate) {
            if len == 2
                && !text::has_date_or_time(&candidate)
                && start > 0
                && usable(start - 1, mask)
                && text::is_attribution_opener(&body[start - 1].text)
                && text::is_attribution_span(&joined(start - 1))
            {
                start -= 1;
            }
            for slot in &mut mask[start..=end] {
                *slot = true;
            }
            return;
        }
    }
}

fn is_foreign_line(item: &BodyLine, foreign: &HashSet<String>) -> bool {
    item.depth == 0
        && !item.text.trim().is_empty()
        && foreign.contains(&text::normalize(&item.text))
}

fn starts_borrowed_quote(rest: &[BodyLine], foreign: &HashSet<String>) -> bool {
    rest.iter()
        .take_while(|item| is_foreign_line(item, foreign))
        .count()
        >= 2
}

/// Lines without a quote marker that belong to the quoted mail just the same: forward
/// separators, horizontal rules, and the `From:`/`Date:`/`Subject:` block some clients paste.
/// One header-shaped line can be prose, so it takes a second one next to it.
fn is_machinery(body: &[BodyLine], at: usize) -> bool {
    let line = &body[at].text;
    if text::is_forward_marker(line) || text::is_rule(line) {
        return true;
    }
    if !text::is_header(line) {
        return false;
    }
    // The scan stops at the end of the body: past it there is no neighbour to find.
    let neighbour = |direction: isize| {
        (1..)
            .map(|step| at as isize + direction * step)
            .map_while(|index| usize::try_from(index).ok().and_then(|i| body.get(i)))
            .find_map(|item| {
                if item.depth > 0 {
                    return Some(false);
                }
                (!item.text.trim().is_empty()).then(|| text::is_header(&item.text))
            })
            .unwrap_or(false)
    };
    neighbour(-1) || neighbour(1)
}

pub(super) fn has_text(run: &[String]) -> bool {
    run.iter().any(|line| !line.trim().is_empty())
}

/// The run without the blank lines around it.
pub(super) fn comment_text(run: &[String]) -> String {
    let first = run.iter().position(|line| !line.trim().is_empty());
    let last = run.iter().rposition(|line| !line.trim().is_empty());
    run[first.unwrap_or(0)..=last.unwrap_or(0)].join("\n")
}

/// Takes the trailers off the end of a reply, where its last paragraph is nothing but trailers.
/// Prose in the same paragraph keeps every line of it in the comment.
pub(super) fn take_trailers(run: &mut Vec<String>) -> Vec<(String, String)> {
    let end = run
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(0, |at| at + 1);
    let start = run[..end]
        .iter()
        .rposition(|line| line.trim().is_empty())
        .map_or(0, |at| at + 1);
    let found: Option<Vec<(String, String)>> = run[start..end]
        .iter()
        .map(|line| {
            text::split_trailer(line).map(|(tag, value)| (tag.to_string(), value.to_string()))
        })
        .collect();
    if found.is_some() {
        run.truncate(start);
    }
    found.unwrap_or_default()
}

/// Takes off the head of the run the lines that repeat what other people wrote earlier in the
/// thread: a quote whose client dropped the markers. One repeated line proves nothing, so it
/// takes at least two.
pub(super) fn take_borrowed(run: &mut Vec<String>, foreign_lines: &HashSet<String>) -> Vec<String> {
    let first = run
        .iter()
        .position(|line| !line.trim().is_empty())
        .unwrap_or(0);
    let taken = run[first..]
        .iter()
        .take_while(|line| {
            !line.trim().is_empty() && foreign_lines.contains(&text::normalize(line))
        })
        .count();
    if taken < 2 {
        return Vec::new();
    }
    run.drain(first..first + taken)
        .filter(|line| !line.trim().is_empty())
        .collect()
}

/// What a mail says, as quotes are compared against it: its lines with quote markers and
/// spacing as any client would show them.
pub(super) fn lines_written(mail: &Mail) -> Vec<String> {
    mail.body
        .iter()
        .filter_map(|line| {
            let text = text::normalize(&line.text);
            (!text.is_empty()).then_some(text)
        })
        .collect()
}

/// The text of a comment as it is compared against quoted lines: line by line, and whole
/// for a line a client rewrapped.
pub(super) fn as_quoted(text: &str) -> (Vec<String>, String) {
    (
        text.lines().map(text::normalize).collect(),
        text::normalize(text),
    )
}
