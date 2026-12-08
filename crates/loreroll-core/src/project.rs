//! Review comments placed against the series as the branch holds it now, rather than as it was
//! sent.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::git::Git;
use crate::local::LocalPatch;
use crate::model::{
    AnchorTarget, AnchoredComment, DiffFile, DiffLine, DiffLineId, Hunk, MessageSection,
    PatchSnapshot, SeriesSnapshot,
};

/// A version of a series as it was sent, placed against the series as the branch holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Projection {
    /// One entry per patch of the sent series, in its order.
    pub patches: Vec<PatchPlace>,
    /// The comments on the sent series, in the order of the thread.
    pub comments: Vec<Placed>,
}

/// Where a sent patch is in the local series. `local` is its place among the local patches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchPlace {
    /// A local patch with the same patch-id: it changes the same lines as when it was sent.
    Same { patch_no: u16, local: usize },
    /// A local patch with the same title, or changing the same files: it changed since it was
    /// sent.
    Changed { patch_no: u16, local: usize },
    /// No patch of the local series is it any more.
    Gone { patch_no: u16 },
}

/// A review comment, placed against the local series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    /// Where the comment is among the comments of the thread.
    pub comment: usize,
    pub place: Place,
    /// Why the comment cannot stand where it was sent; absent when it stands there.
    pub outdated: Option<Outdated>,
}

/// Where a comment is shown in the local series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// A line of a local patch's diff.
    Line {
        local: usize,
        path: String,
        line: DiffLineId,
    },
    /// A line of a local patch's commit message, or of the text under its `---`.
    CommitMessage {
        local: usize,
        section: MessageSection,
        line_no: u32,
    },
    /// A hunk of a local patch's diff (`hunk` is 0-based within `DiffFile::hunks`).
    Hunk {
        local: usize,
        path: String,
        hunk: u32,
    },
    File {
        local: usize,
        path: String,
    },
    /// The top of a local patch, or of a patch that is gone and has no local patch to name.
    Patch {
        local: Option<usize>,
    },
    Series,
}

/// Why a comment cannot stand where it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outdated {
    /// The line it was on is no longer a line of the patch.
    LineGone,
    /// Several lines of the patch read like the one it was on, and nothing tells them apart.
    LineAmbiguous,
    /// The hunk it was on changed or is no longer in the file.
    HunkGone,
    /// The file it was on is no longer changed by the patch.
    FileGone,
    /// The patch it was on is no longer in the series.
    PatchGone,
}

/// The patch-ids of the patches of `sent`, as `git patch-id --stable` computes them from
/// their diffs. They are what tells a patch that did not change from one that did.
pub fn patch_ids(git: &Git, sent: &SeriesSnapshot) -> Result<Vec<Option<String>>, Error> {
    sent.patches
        .iter()
        .map(|patch| git.patch_id(&patch.files))
        .collect()
}

/// Whether the comment is on the series at `series` among the thread's: on one of its
/// patches, or on the series as a whole.
pub fn on_series(comment: &AnchoredComment, series: usize) -> bool {
    u16::try_from(series).ok() == addresses(comment.anchor.target()).0
}

/// Places the comments on one version of a series against the patches of the local series.
/// `sent_ids` is what [`patch_ids`] said of `sent`; `local` is the series as the branch holds
/// it, oldest patch first. The comments come with their places among the thread's, and are
/// those [`on_series`] names.
pub fn project<'a>(
    sent: &SeriesSnapshot,
    sent_ids: &[Option<String>],
    local: &[LocalPatch],
    comments: impl IntoIterator<Item = (usize, &'a AnchoredComment)>,
) -> Projection {
    let patches = match_patches(&sent.patches, sent_ids, local);
    Projection {
        comments: comments
            .into_iter()
            .map(|(comment, on)| place(comment, on, &patches, sent, local))
            .collect(),
        patches,
    }
}

/// The series and the patch a target is on. The series as a whole has no patch, and a thread
/// without a series has neither.
fn addresses(target: &AnchorTarget) -> (Option<u16>, Option<u16>) {
    use AnchorTarget as T;
    match target {
        T::Line {
            series, patch_no, ..
        }
        | T::CommitMessageLine {
            series, patch_no, ..
        }
        | T::Hunk {
            series, patch_no, ..
        }
        | T::File {
            series, patch_no, ..
        }
        | T::Patch { series, patch_no } => (Some(*series), Some(*patch_no)),
        T::Series { series } => (*series, None),
    }
}

/// A sent patch while it is being found in the local series.
#[derive(Clone, Copy)]
struct Found {
    local: usize,
    changed: bool,
}

impl PatchPlace {
    fn patch_no(&self) -> u16 {
        match self {
            Self::Same { patch_no, .. }
            | Self::Changed { patch_no, .. }
            | Self::Gone { patch_no } => *patch_no,
        }
    }

    /// Where the sent patch is among the local patches, when it still is one.
    pub fn local(&self) -> Option<usize> {
        match self {
            Self::Same { local, .. } | Self::Changed { local, .. } => Some(*local),
            Self::Gone { .. } => None,
        }
    }

    /// Whether the local patch is the one that was sent.
    pub fn same(&self) -> bool {
        matches!(self, Self::Same { .. })
    }
}

/// Finds each sent patch in the local series, by what tells them apart best:
///
/// 1. The same patch-id: the patch is the one that was sent.
/// 2. The same title, or else the same files changed, more than any other pair: the patch
///    changed since it was sent.
///
/// A patch that shares neither with any local patch is gone, whatever its place in the
/// series: a place says of two patches no more than that both have one, and the comments of
/// the old one would stand on the new one as if they were about it.
fn match_patches(
    sent: &[PatchSnapshot],
    sent_ids: &[Option<String>],
    local: &[LocalPatch],
) -> Vec<PatchPlace> {
    let mut found = vec![None; sent.len()];
    let mut taken = vec![false; local.len()];
    for (i, found) in found.iter_mut().enumerate() {
        if let Some(j) = (0..local.len()).find(|&j| {
            !taken[j] && local[j].patch_id.is_some() && sent_ids.get(i) == Some(&local[j].patch_id)
        }) {
            *found = Some(Found {
                local: j,
                changed: false,
            });
            taken[j] = true;
        }
    }

    let titles: Vec<String> = sent.iter().map(|patch| title(&patch.subject)).collect();
    let now_titles: Vec<String> = local.iter().map(|patch| title(&patch.subject)).collect();
    for i in 0..sent.len() {
        if found[i].is_some() {
            continue;
        }
        // One patch on each side carries the title, or the title says which is which not at all.
        let also_sent = (0..sent.len())
            .filter(|&k| k != i && found[k].is_none() && titles[k] == titles[i])
            .count();
        let also_here: Vec<usize> = (0..local.len())
            .filter(|&j| !taken[j] && now_titles[j] == titles[i])
            .collect();
        if also_sent == 0
            && let [j] = also_here[..]
        {
            found[i] = Some(Found {
                local: j,
                changed: true,
            });
            taken[j] = true;
        }
    }

    let files: Vec<BTreeSet<&str>> = sent.iter().map(|patch| touched(&patch.files)).collect();
    let now_files: Vec<BTreeSet<&str>> = local.iter().map(|patch| touched(&patch.files)).collect();
    while let Some((i, j)) = closest(&found, &taken, &files, &now_files) {
        found[i] = Some(Found {
            local: j,
            changed: true,
        });
        taken[j] = true;
    }

    (0..sent.len())
        .map(|i| match found[i] {
            Some(Found {
                local,
                changed: false,
            }) => PatchPlace::Same {
                patch_no: sent[i].patch_no,
                local,
            },
            Some(Found {
                local,
                changed: true,
            }) => PatchPlace::Changed {
                patch_no: sent[i].patch_no,
                local,
            },
            None => PatchPlace::Gone {
                patch_no: sent[i].patch_no,
            },
        })
        .collect()
}

/// A title as far as it tells patches apart: one space between its words, and no case.
fn title(subject: &str) -> String {
    subject
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The files a patch changes, by either of their names.
fn touched(files: &[DiffFile]) -> BTreeSet<&str> {
    files
        .iter()
        .flat_map(|file| [Some(file.path.as_str()), file.old_path.as_deref()])
        .flatten()
        .collect()
}

/// A pair of a sent patch and a local patch, neither found yet, that share files: at least
/// half of what the larger of them changes, and more than either shares with any other.
fn closest(
    found: &[Option<Found>],
    taken: &[bool],
    files: &[BTreeSet<&str>],
    now: &[BTreeSet<&str>],
) -> Option<(usize, usize)> {
    let shared = |i: usize, j: usize| files[i].intersection(&now[j]).count();
    let close = |i: usize, j: usize| {
        let shared = shared(i, j);
        shared > 0 && shared * 2 >= files[i].len().max(now[j].len())
    };
    for i in 0..files.len() {
        if found[i].is_some() {
            continue;
        }
        for j in 0..now.len() {
            if taken[j] || !close(i, j) {
                continue;
            }
            let alone = (0..now.len())
                .filter(|&k| k != j && !taken[k] && close(i, k))
                .all(|k| shared(i, k) < shared(i, j))
                && (0..files.len())
                    .filter(|&k| k != i && found[k].is_none() && close(k, j))
                    .all(|k| shared(k, j) < shared(i, j));
            if alone {
                return Some((i, j));
            }
        }
    }
    None
}

fn place(
    comment: usize,
    on: &AnchoredComment,
    patches: &[PatchPlace],
    sent: &SeriesSnapshot,
    local: &[LocalPatch],
) -> Placed {
    let target = on.anchor.target();
    let found = |patch_no: u16| {
        let at = patches.iter().find(|at| at.patch_no() == patch_no);
        let was = sent.patches.iter().find(|was| was.patch_no == patch_no);
        at.zip(was)
    };
    let gone = || (Place::Patch { local: None }, Some(Outdated::PatchGone));
    // `None` is the series as a whole: it is where it was whatever became of the patches.
    let placed = match target {
        AnchorTarget::Series { .. } => None,
        AnchorTarget::Patch { patch_no, .. } => Some(match found(*patch_no) {
            Some((at, _)) => match at.local() {
                Some(j) => (top(Some(j)), None),
                None => gone(),
            },
            None => gone(),
        }),
        AnchorTarget::File { patch_no, path, .. } => Some(match found(*patch_no) {
            Some((at, _)) => match at.local() {
                Some(j) => place_file(path, &local[j], j),
                None => gone(),
            },
            None => gone(),
        }),
        AnchorTarget::Hunk {
            patch_no,
            path,
            hunk,
            ..
        } => Some(match found(*patch_no) {
            Some((at, was)) => match at.local() {
                Some(j) => place_hunk(was, path, *hunk, &local[j], j, at.same()),
                None => gone(),
            },
            None => gone(),
        }),
        AnchorTarget::Line {
            patch_no,
            path,
            line,
            ..
        } => Some(match found(*patch_no) {
            Some((at, was)) => match at.local() {
                Some(j) => place_line(was, path, *line, &local[j], j, at.same()),
                None => gone(),
            },
            None => gone(),
        }),
        AnchorTarget::CommitMessageLine {
            patch_no,
            section,
            line_no,
            ..
        } => Some(match found(*patch_no) {
            Some((at, was)) => match at.local() {
                Some(j) => place_prose(was, *section, *line_no, &local[j], j),
                None => gone(),
            },
            None => gone(),
        }),
    };
    let (place, outdated) = placed.unwrap_or((Place::Series, None));
    Placed {
        comment,
        place,
        outdated,
    }
}

fn top(local: Option<usize>) -> Place {
    Place::Patch { local }
}

/// The file a patch changes under either of its names.
fn file_named<'a>(files: &'a [DiffFile], path: &str) -> Option<&'a DiffFile> {
    files
        .iter()
        .find(|file| file.path == path || file.old_path.as_deref() == Some(path))
}

fn lines(file: &DiffFile) -> impl Iterator<Item = &DiffLine> {
    file.hunks.iter().flat_map(|hunk| &hunk.lines)
}

fn place_file(path: &str, now: &LocalPatch, local: usize) -> (Place, Option<Outdated>) {
    match file_named(&now.files, path) {
        Some(file) => (
            Place::File {
                local,
                path: file.path.clone(),
            },
            None,
        ),
        None => (top(Some(local)), Some(Outdated::FileGone)),
    }
}

/// Projects a hunk-level comment conservatively: an identical hunk stays on that hunk without
/// being marked outdated; a uniquely matching edited hunk stays on that hunk marked outdated;
/// a missing or ambiguous hunk falls back to the file marked outdated. Never invents a line.
fn place_hunk(
    was: &PatchSnapshot,
    path: &str,
    hunk: u32,
    now: &LocalPatch,
    local: usize,
    same: bool,
) -> (Place, Option<Outdated>) {
    let Some(was_file) = file_named(&was.files, path) else {
        return (top(Some(local)), None);
    };
    let Some(was_hunk) = was_file.hunks.get(hunk as usize) else {
        return (top(Some(local)), None);
    };
    let Some(now_file) = file_named(&now.files, path) else {
        return (top(Some(local)), Some(Outdated::FileGone));
    };
    let at_hunk = |idx: usize| Place::Hunk {
        local,
        path: now_file.path.clone(),
        hunk: u32::try_from(idx).unwrap_or(u32::MAX),
    };
    let shown = Place::File {
        local,
        path: now_file.path.clone(),
    };
    if same
        && now_file
            .hunks
            .get(hunk as usize)
            .is_some_and(|candidate| same_hunk_lines(was_hunk, candidate))
    {
        return (at_hunk(hunk as usize), None);
    }
    let exact: Vec<usize> = now_file
        .hunks
        .iter()
        .enumerate()
        .filter_map(|(idx, candidate)| same_hunk_lines(was_hunk, candidate).then_some(idx))
        .collect();
    if exact.len() == 1 {
        return (at_hunk(exact[0]), None);
    }
    if exact.len() > 1 {
        return (shown, Some(Outdated::HunkGone));
    }
    match corresponding_hunk(was_hunk, now_file) {
        Some(idx) => (at_hunk(idx), Some(Outdated::HunkGone)),
        None => (shown, Some(Outdated::HunkGone)),
    }
}

fn same_hunk_lines(a: &Hunk, b: &Hunk) -> bool {
    a.lines.len() == b.lines.len()
        && a.lines
            .iter()
            .zip(&b.lines)
            .all(|(x, y)| x.kind == y.kind && x.text == y.text)
}

/// Finds the unique hunk in `now_file` that clearly corresponds to an edited `was_hunk`.
fn corresponding_hunk(was_hunk: &Hunk, now_file: &DiffFile) -> Option<usize> {
    let was_texts: BTreeSet<&str> = was_hunk
        .lines
        .iter()
        .map(|line| line.text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if was_texts.is_empty() {
        return None;
    }
    let min_overlap = was_texts.len().min(2);
    let mut scored: Vec<(usize, usize)> = now_file
        .hunks
        .iter()
        .enumerate()
        .filter_map(|(idx, candidate)| {
            let matched = candidate
                .lines
                .iter()
                .map(|line| line.text.trim())
                .filter(|text| !text.is_empty() && was_texts.contains(text))
                .collect::<BTreeSet<_>>()
                .len();
            (matched >= min_overlap).then_some((idx, matched))
        })
        .collect();
    let best = scored.iter().map(|&(_, score)| score).max()?;
    scored.retain(|&(_, score)| score == best);
    if scored.len() == 1 {
        return Some(scored[0].0);
    }
    let section = was_hunk
        .section
        .as_deref()
        .filter(|s| !s.trim().is_empty())?;
    let by_section: Vec<usize> = scored
        .into_iter()
        .filter_map(|(idx, _)| {
            (now_file.hunks[idx].section.as_deref() == Some(section)).then_some(idx)
        })
        .collect();
    (by_section.len() == 1).then(|| by_section[0])
}

/// Puts the comment on the line of the local patch that reads as the line it was on. A patch
/// that did not change keeps its lines in order, which settles lines that read alike; in one
/// that changed, the lines around them do.
fn place_line(
    was: &PatchSnapshot,
    path: &str,
    line: DiffLineId,
    now: &LocalPatch,
    local: usize,
    same: bool,
) -> (Place, Option<Outdated>) {
    let Some(was_file) = file_named(&was.files, path) else {
        return (top(Some(local)), None);
    };
    let Some(was_line) = lines(was_file).find(|line_of| line_of.id == line) else {
        return (top(Some(local)), None);
    };
    let Some(now_file) = file_named(&now.files, path) else {
        return (top(Some(local)), Some(Outdated::FileGone));
    };
    let shown = Place::File {
        local,
        path: now_file.path.clone(),
    };
    let mut alike =
        lines(now_file).filter(|line| line.kind == was_line.kind && line.text == was_line.text);
    match (alike.next(), alike.next()) {
        (None, _) => (shown, Some(Outdated::LineGone)),
        (Some(one), None) => (
            Place::Line {
                local,
                path: now_file.path.clone(),
                line: one.id,
            },
            None,
        ),
        (Some(_), Some(_)) => match among_alike(was_file, was_line, now_file, same) {
            Some(line) => (
                Place::Line {
                    local,
                    path: now_file.path.clone(),
                    line,
                },
                None,
            ),
            None => (shown, Some(Outdated::LineAmbiguous)),
        },
    }
}

/// Which of the lines of `now_file` that read like `was_line` is the one it is.
fn among_alike(
    was_file: &DiffFile,
    was_line: &DiffLine,
    now_file: &DiffFile,
    same: bool,
) -> Option<DiffLineId> {
    let alike = |line: &DiffLine| line.kind == was_line.kind && line.text == was_line.text;
    if same {
        let at = lines(was_file).position(|line| line.id == was_line.id)?;
        return lines(now_file)
            .nth(at)
            .filter(|line| alike(line))
            .map(|line| line.id);
    }
    let (was_hunk, was_at) = at_in_hunk(was_file, was_line.id)?;
    let was_lines = &was_file.hunks[was_hunk].lines;
    let mut scores = Vec::new();
    for hunk in &now_file.hunks {
        for (at, line) in hunk.lines.iter().enumerate() {
            if alike(line) {
                scores.push((
                    reads_alike_around(was_lines, was_at, &hunk.lines, at),
                    line.id,
                ));
            }
        }
    }
    let most = scores.iter().map(|(score, _)| *score).max()?;
    // The best of them, and the only one to read as much alike.
    if most == 0 || scores.iter().filter(|(score, _)| *score == most).count() > 1 {
        return None;
    }
    scores
        .into_iter()
        .find_map(|(score, line)| (score == most).then_some(line))
}

fn at_in_hunk(file: &DiffFile, id: DiffLineId) -> Option<(usize, usize)> {
    file.hunks.iter().enumerate().find_map(|(hunk, lines)| {
        lines
            .lines
            .iter()
            .position(|line| line.id == id)
            .map(|at| (hunk, at))
    })
}

/// How many lines in a row read alike on each side of two lines.
const REACH: usize = 5;

fn reads_alike_around(was: &[DiffLine], at: usize, now: &[DiffLine], now_at: usize) -> usize {
    run(
        |t| Some((at.checked_sub(t)?, now_at.checked_sub(t)?)),
        was,
        now,
    ) + run(
        |t| (at + t < was.len() && now_at + t < now.len()).then_some((at + t, now_at + t)),
        was,
        now,
    )
}

/// The lines in a row, up to [`REACH`], that read alike at the places `nth` names.
fn run(nth: impl Fn(usize) -> Option<(usize, usize)>, was: &[DiffLine], now: &[DiffLine]) -> usize {
    (1..=REACH)
        .take_while(|&t| nth(t).is_some_and(|(x, y)| was[x].text == now[y].text))
        .count()
}

fn place_prose(
    was: &PatchSnapshot,
    section: MessageSection,
    line_no: u32,
    now: &LocalPatch,
    local: usize,
) -> (Place, Option<Outdated>) {
    let (was, now) = match section {
        MessageSection::Message => (&was.message, &now.message),
        MessageSection::Notes => (&was.notes, &now.notes),
    };
    let Some(text) = was.get(line_no as usize) else {
        return (top(Some(local)), None);
    };
    let at = |line_no: usize| Place::CommitMessage {
        local,
        section,
        line_no: u32::try_from(line_no).unwrap_or(u32::MAX),
    };
    if now.get(line_no as usize) == Some(text) {
        return (at(line_no as usize), None);
    }
    // The line moved with what was written above it, or it is gone.
    let mut moved = now
        .iter()
        .enumerate()
        .filter_map(|(at, other)| (other == text).then_some(at));
    match (moved.next(), moved.next()) {
        (Some(one), None) => (at(one), None),
        _ => (top(Some(local)), Some(Outdated::LineGone)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::diff::{parse_diff, parse_patch};
    use crate::model::{Anchor, MsgId, PatchFallback, PatchLine};

    const DIFF: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,4 +1,4 @@
 a
-b
+B
 c
 d
";

    /// The mail of a patch, below its subject.
    const MAIL: &str = "Explain the change.

---
A note kept while the series is edited.

diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,4 +1,4 @@
 a
-b
+B
 c
 d
";

    /// `DIFF` with a line added above the change.
    const MOVED: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,6 +1,6 @@
 x
 a
-b
+B
 c
 d
";

    /// Two changes that read alike.
    const ALIKE: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,6 +1,6 @@
 a
-B
+B
 c
 a
-B
+B
 c
";

    /// `ALIKE` with a line added at each end.
    const ALIKE_MOVED: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,8 +1,8 @@
 x
 a
-B
+B
 c
 a
-B
+B
 c
 y
";

    /// A line between two others, as sent.
    const BETWEEN: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -0,0 +1,3 @@
+A
+B
+C
";

    /// The line of `BETWEEN`, twice, between lines that were not there.
    const TWICE: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -0,0 +1,5 @@
+Q
+B
+R
+B
+S
";

    fn series(patches: Vec<PatchSnapshot>) -> SeriesSnapshot {
        SeriesSnapshot {
            root: MsgId::new("cover"),
            change_id: None,
            base_commit: None,
            version: 2,
            expected_patches: u32::try_from(patches.len()).unwrap_or(u32::MAX),
            subject: String::from("probe"),
            patches,
            trailers: Vec::new(),
        }
    }

    /// A patch as it was sent, from the text of its mail.
    fn was(patch_no: u16, subject: &str, mail: &str) -> PatchSnapshot {
        let mut next_id = DiffLineId::FIRST;
        let lines: Vec<&str> = mail.lines().collect();
        let body = parse_patch(&lines, &mut next_id);
        PatchSnapshot {
            patch_no,
            msgid: MsgId::new(format!("patch-{patch_no}")),
            subject: subject.to_string(),
            author: Arc::from("Probe"),
            date: None,
            message: body.message,
            notes: body.notes,
            trailers: Vec::new(),
            files: body.files,
        }
    }

    /// A patch as the branch holds it, with the patch-id it would have.
    fn now(
        commit: &str,
        subject: &str,
        message: &[&str],
        diff: &str,
        patch_id: &str,
    ) -> LocalPatch {
        let mut next_id = DiffLineId::FIRST;
        let lines: Vec<&str> = diff.lines().collect();
        LocalPatch {
            commit: commit.to_string(),
            subject: subject.to_string(),
            author: String::from("Probe <probe@example.org>"),
            date: None,
            message: message.iter().map(|line| line.to_string()).collect(),
            notes: Vec::new(),
            files: parse_diff(&lines, &mut next_id),
            patch_id: Some(patch_id.to_string()),
        }
    }

    /// A change to `path` only.
    fn change(path: &str) -> String {
        format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-{path}\n+{path} again\n"
        )
    }

    fn comment(anchor: Anchor) -> AnchoredComment {
        AnchoredComment {
            msgid: MsgId::new("reply"),
            segment: 0,
            comment_key: crate::model::CommentKey::new("reply#0000000000000000#0"),
            in_reply_to: None,
            author: Arc::from("Reviewer"),
            date: None,
            anchor,
            text: String::from("A remark."),
        }
    }

    fn on_line(patch_no: u16, path: &str, line: u32) -> AnchoredComment {
        comment(Anchor::high_line(
            0,
            patch_no,
            PatchLine::Diff {
                path: path.to_string(),
                line: DiffLineId::from(line),
            },
        ))
    }

    fn on_message(section: MessageSection, line_no: u32) -> AnchoredComment {
        comment(Anchor::high_line(
            0,
            1,
            PatchLine::Message { section, line_no },
        ))
    }

    fn projected(
        sent: &SeriesSnapshot,
        ids: &[&str],
        local: &[LocalPatch],
        comments: &[AnchoredComment],
    ) -> Projection {
        let ids: Vec<Option<String>> = ids.iter().map(|id| Some(id.to_string())).collect();
        project(sent, &ids, local, comments.iter().enumerate())
    }

    /// Where each comment is shown, and why it cannot stand where it was.
    fn shown(projection: &Projection) -> Vec<(Place, Option<Outdated>)> {
        projection
            .comments
            .iter()
            .map(|placed| (placed.place.clone(), placed.outdated))
            .collect()
    }

    #[test]
    fn a_patch_that_did_not_change_keeps_its_comments_where_they_were() {
        let sent = series(vec![
            was(1, "net: add a thing", MAIL),
            was(2, "net: use it", &MAIL.replace("f.c", "g.c")),
        ]);
        // Reordered locally, under other commit names.
        let local = [
            now(
                "c2",
                "net: use it",
                &["Explain the change."],
                &DIFF.replace("f.c", "g.c"),
                "id-two",
            ),
            now(
                "c1",
                "net: add a thing",
                &["Explain the change."],
                DIFF,
                "id-one",
            ),
        ];
        let ids = ["id-one", "id-two"];

        let projection = projected(
            &sent,
            &ids,
            &local,
            &[
                on_line(1, "f.c", 2),
                on_line(2, "g.c", 2),
                comment(Anchor::file(0, 2, "g.c")),
                comment(Anchor::patch(0, 1, PatchFallback::TopPosting)),
                comment(Anchor::series(Some(0))),
            ],
        );

        assert_eq!(
            projection.patches,
            [
                PatchPlace::Same {
                    patch_no: 1,
                    local: 1,
                },
                PatchPlace::Same {
                    patch_no: 2,
                    local: 0,
                },
            ]
        );
        assert_eq!(
            shown(&projection),
            [
                (
                    Place::Line {
                        local: 1,
                        path: "f.c".into(),
                        line: 2.into(),
                    },
                    None,
                ),
                (
                    Place::Line {
                        local: 0,
                        path: "g.c".into(),
                        line: 2.into(),
                    },
                    None,
                ),
                (
                    Place::File {
                        local: 0,
                        path: "g.c".into()
                    },
                    None
                ),
                (Place::Patch { local: Some(1) }, None),
                (Place::Series, None),
            ]
        );
        // Only a comment on this series is this series' to place.
        let on_patch = |series| comment(Anchor::patch(series, 1, PatchFallback::TopPosting));
        assert!(on_series(&on_patch(0), 0));
        assert!(!on_series(&on_patch(1), 0));
        assert!(on_series(&comment(Anchor::series(Some(0))), 0));
        assert!(!on_series(&comment(Anchor::series(None)), 0));
    }

    #[test]
    fn a_changed_patch_keeps_a_comment_whose_line_moved() {
        let sent = series(vec![was(1, "net: add a thing", MAIL)]);
        let local = [now(
            "c1",
            "net: add a thing",
            &["Explain the change."],
            MOVED,
            "changed",
        )];

        let projection = projected(&sent, &["sent"], &local, &[on_line(1, "f.c", 2)]);

        assert_eq!(
            projection.patches,
            [PatchPlace::Changed {
                patch_no: 1,
                local: 0,
            }]
        );
        assert_eq!(
            shown(&projection),
            [(
                Place::Line {
                    local: 0,
                    path: "f.c".into(),
                    line: 3.into(),
                },
                None,
            )]
        );
    }

    #[test]
    fn a_comment_on_what_is_gone_stands_higher_and_says_why() {
        let sent = series(vec![was(1, "net: add a thing", MAIL)]);
        let ids = ["sent"];

        // The line changed.
        let local = [now(
            "c1",
            "net: add a thing",
            &[],
            &DIFF.replace("+B", "+B2"),
            "changed",
        )];
        assert_eq!(
            shown(&projected(&sent, &ids, &local, &[on_line(1, "f.c", 2)])),
            [(
                Place::File {
                    local: 0,
                    path: "f.c".into(),
                },
                Some(Outdated::LineGone),
            )]
        );

        // The file is no longer changed.
        let local = [now(
            "c1",
            "net: add a thing",
            &[],
            &DIFF.replace("f.c", "h.c"),
            "changed",
        )];
        assert_eq!(
            shown(&projected(
                &sent,
                &ids,
                &local,
                &[on_line(1, "f.c", 2), comment(Anchor::file(0, 1, "f.c"))]
            )),
            [
                (Place::Patch { local: Some(0) }, Some(Outdated::FileGone)),
                (Place::Patch { local: Some(0) }, Some(Outdated::FileGone)),
            ]
        );
        // What is still changed by the patch keeps its comments at the file.
        let local = [now("c1", "net: add a thing", &[], DIFF, "changed")];
        assert_eq!(
            shown(&projected(
                &sent,
                &ids,
                &local,
                &[comment(Anchor::file(0, 1, "f.c"))]
            )),
            [(
                Place::File {
                    local: 0,
                    path: "f.c".into()
                },
                None
            )]
        );

        // The patch is gone: the series has fewer patches now, and none reads like it.
        let sent = series(vec![
            was(1, "net: add a thing", MAIL),
            was(2, "net: use it", &MAIL.replace("f.c", "g.c")),
        ]);
        let local = [now("c9", "unrelated: thing", &[], &change("u.c"), "other")];
        let projection = projected(
            &sent,
            &["sent", "sent-too"],
            &local,
            &[
                on_line(1, "f.c", 2),
                comment(Anchor::file(0, 1, "f.c")),
                comment(Anchor::patch(0, 1, PatchFallback::TopPosting)),
            ],
        );
        assert_eq!(
            projection.patches,
            [
                PatchPlace::Gone { patch_no: 1 },
                PatchPlace::Gone { patch_no: 2 },
            ]
        );
        assert_eq!(
            shown(&projection),
            [
                (Place::Patch { local: None }, Some(Outdated::PatchGone)),
                (Place::Patch { local: None }, Some(Outdated::PatchGone)),
                (Place::Patch { local: None }, Some(Outdated::PatchGone)),
            ]
        );
    }

    #[test]
    fn lines_that_read_alike_are_told_apart_by_what_is_around_them() {
        let sent = series(vec![was(1, "net: add a thing", ALIKE)]);
        let second = on_line(1, "f.c", 6);

        // The patch changed around the lines: the one with the same lines around it is meant.
        let local = [now("c1", "net: add a thing", &[], ALIKE_MOVED, "changed")];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                std::slice::from_ref(&second)
            )),
            [(
                Place::Line {
                    local: 0,
                    path: "f.c".into(),
                    line: 7.into(),
                },
                None,
            )]
        );

        // The patch did not change: the line is the one at the same place.
        let local = [now("c1", "net: add a thing", &[], ALIKE, "sent")];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                std::slice::from_ref(&second)
            )),
            [(
                Place::Line {
                    local: 0,
                    path: "f.c".into(),
                    line: 6.into(),
                },
                None,
            )]
        );

        // A patch that changed, with nothing around alike lines to tell them apart: the
        // comment stands at the file.
        let sent = series(vec![was(1, "net: add a thing", BETWEEN)]);
        let local = [now("c1", "net: add a thing", &[], TWICE, "changed")];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                &[on_line(1, "f.c", 1)]
            )),
            [(
                Place::File {
                    local: 0,
                    path: "f.c".into(),
                },
                Some(Outdated::LineAmbiguous),
            )]
        );
    }

    #[test]
    fn patches_are_paired_by_title_and_then_by_the_files_they_change() {
        let for_file = |patch_no: u16, subject: &str, path: &str| {
            was(patch_no, subject, &format!("Body.\n\n{}", change(path)))
        };
        let sent = series(vec![
            for_file(1, "a: one", "x.c"),
            for_file(2, "b: two", "y.c"),
            for_file(3, "c: three", "z.c"),
            for_file(4, "d: four", "w.c"),
        ]);
        let local = [
            now("c0", "b: two, with a fix", &[], &change("y.c"), "n0"),
            now("c1", "A:  ONE", &[], &change("x.c"), "n1"),
            now("c2", "e: five", &[], &change("v.c"), "n2"),
        ];
        let ids = ["s1", "s2", "s3", "s4"];

        assert_eq!(
            projected(&sent, &ids, &local, &[]).patches,
            [
                PatchPlace::Changed {
                    patch_no: 1,
                    local: 1,
                },
                PatchPlace::Changed {
                    patch_no: 2,
                    local: 0,
                },
                PatchPlace::Gone { patch_no: 3 },
                PatchPlace::Gone { patch_no: 4 },
            ]
        );
    }

    #[test]
    fn a_patch_that_shares_its_id_its_title_and_its_files_with_none_is_gone() {
        let for_file = |patch_no: u16, subject: &str, path: &str| {
            was(patch_no, subject, &format!("Body.\n\n{}", change(path)))
        };
        let sent = series(vec![
            for_file(1, "a: one", "x.c"),
            for_file(2, "b: two", "y.c"),
        ]);

        // As many patches as before. A place in the series says of two patches no more than
        // that both have one: what was said of the old ones is not hung on the new ones.
        let local = [
            now("c0", "x: nine", &[], &change("p.c"), "n0"),
            now("c1", "y: eight", &[], &change("q.c"), "n1"),
        ];
        let projection = projected(
            &sent,
            &["s1", "s2"],
            &local,
            &[
                comment(Anchor::patch(0, 2, PatchFallback::TopPosting)),
                on_line(1, "x.c", 2),
            ],
        );
        assert_eq!(
            projection.patches,
            [
                PatchPlace::Gone { patch_no: 1 },
                PatchPlace::Gone { patch_no: 2 },
            ]
        );
        assert_eq!(
            shown(&projection),
            [
                (Place::Patch { local: None }, Some(Outdated::PatchGone)),
                (Place::Patch { local: None }, Some(Outdated::PatchGone)),
            ]
        );

        // One of them is still known by its title: the other is gone all the same.
        let local = [
            now("c0", "b: two", &[], &change("q.c"), "n0"),
            now("c1", "y: eight", &[], &change("p.c"), "n1"),
        ];
        assert_eq!(
            projected(&sent, &["s1", "s2"], &local, &[]).patches,
            [
                PatchPlace::Gone { patch_no: 1 },
                PatchPlace::Changed {
                    patch_no: 2,
                    local: 0,
                },
            ]
        );

        // A title two of them share names neither.
        let sent = series(vec![
            for_file(1, "a: one", "x.c"),
            for_file(2, "a: one", "y.c"),
        ]);
        let local = [
            now("c0", "a: one", &[], &change("p.c"), "n0"),
            now("c1", "y: eight", &[], &change("q.c"), "n1"),
        ];
        assert_eq!(
            projected(&sent, &["s1", "s2"], &local, &[]).patches,
            [
                PatchPlace::Gone { patch_no: 1 },
                PatchPlace::Gone { patch_no: 2 },
            ]
        );

        // The series did not keep as many patches.
        let sent = series(vec![for_file(1, "a: one", "x.c")]);
        let local = [
            now("c0", "x: nine", &[], &change("p.c"), "n0"),
            now("c1", "y: eight", &[], &change("q.c"), "n1"),
        ];
        assert_eq!(
            projected(&sent, &["s1"], &local, &[]).patches,
            [PatchPlace::Gone { patch_no: 1 }]
        );
    }

    #[test]
    fn a_line_of_the_message_is_followed_to_where_it_moved() {
        let sent = series(vec![was(1, "net: add a thing", MAIL)]);

        let mut local = [now(
            "c1",
            "net: add a thing",
            &["A longer introduction.", "Explain the change."],
            DIFF,
            "changed",
        )];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                &[on_message(MessageSection::Message, 0)]
            )),
            [(
                Place::CommitMessage {
                    local: 0,
                    section: MessageSection::Message,
                    line_no: 1,
                },
                None,
            )]
        );

        local[0].message = vec![String::from("Something else entirely.")];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                &[on_message(MessageSection::Message, 0)]
            )),
            [(Place::Patch { local: Some(0) }, Some(Outdated::LineGone),)]
        );

        // The note b4 keeps under `---` while the series is edited.
        local[0].notes = vec![String::from("A note kept while the series is edited.")];
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                &[on_message(MessageSection::Notes, 0)]
            )),
            [(
                Place::CommitMessage {
                    local: 0,
                    section: MessageSection::Notes,
                    line_no: 0,
                },
                None,
            )]
        );
        local[0].notes.clear();
        assert_eq!(
            shown(&projected(
                &sent,
                &["sent"],
                &local,
                &[on_message(MessageSection::Notes, 0)]
            )),
            [(Place::Patch { local: Some(0) }, Some(Outdated::LineGone),)]
        );
    }

    #[test]
    fn hunk_comments_project_conservatively_across_rerolls() {
        const TWO_HUNKS: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,4 +1,4 @@ static int first(void)
 alpha();
-old_one();
+new_one();
 tail_one();
@@ -30,4 +30,4 @@ static int second(void)
 beta();
-old_two();
+new_two();
 tail_two();
";
        const SHIFTED: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,2 +1,3 @@ static int intro(void)
 zero();
+added_intro();
@@ -10,4 +11,4 @@ static int first(void)
 alpha();
-old_one();
+new_one();
 tail_one();
@@ -40,4 +41,4 @@ static int second(void)
 beta();
-old_two();
+new_two();
 tail_two();
";
        const EDITED_SECOND: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,4 +1,4 @@ static int first(void)
 alpha();
-old_one();
+new_one();
 tail_one();
@@ -30,4 +30,4 @@ static int second(void)
 beta();
-old_two();
+newer_two();
 tail_two();
";
        const SECOND_REMOVED: &str = "diff --git a/f.c b/f.c
--- a/f.c
+++ b/f.c
@@ -1,4 +1,4 @@ static int first(void)
 alpha();
-old_one();
+new_one();
 tail_one();
";
        let mut next = DiffLineId::FIRST;
        let sent_patch = PatchSnapshot {
            patch_no: 1,
            msgid: MsgId::new("p1"),
            subject: String::from("p1"),
            author: Arc::from("Dev"),
            date: None,
            message: Vec::new(),
            notes: Vec::new(),
            trailers: Vec::new(),
            files: parse_diff(&TWO_HUNKS.lines().collect::<Vec<_>>(), &mut next),
        };
        let sent = SeriesSnapshot {
            root: MsgId::new("cover"),
            change_id: None,
            base_commit: None,
            version: 1,
            expected_patches: 1,
            subject: String::from("series"),
            trailers: Vec::new(),
            patches: vec![sent_patch],
        };
        let on_hunk1 = [comment(Anchor::quoted_hunk(0, 1, "f.c", 1))];

        // 1. Identical patch -> stays on hunk 1, not outdated.
        let local_same = [now("c1", "p1", &[], TWO_HUNKS, "same")];
        assert_eq!(
            shown(&projected(&sent, &["same"], &local_same, &on_hunk1)),
            [(
                Place::Hunk {
                    local: 0,
                    path: "f.c".into(),
                    hunk: 1,
                },
                None,
            )]
        );

        // 2. New hunk inserted above, target hunk verbatim -> follows to hunk 2, not outdated.
        let local_shifted = [now("c2", "p1", &[], SHIFTED, "diff1")];
        assert_eq!(
            shown(&projected(&sent, &["same"], &local_shifted, &on_hunk1)),
            [(
                Place::Hunk {
                    local: 0,
                    path: "f.c".into(),
                    hunk: 2,
                },
                None,
            )]
        );

        // 3. Target hunk edited -> stays on corresponding hunk 1, marked HunkGone (never invents a line).
        let local_edited = [now("c3", "p1", &[], EDITED_SECOND, "diff2")];
        assert_eq!(
            shown(&projected(&sent, &["same"], &local_edited, &on_hunk1)),
            [(
                Place::Hunk {
                    local: 0,
                    path: "f.c".into(),
                    hunk: 1,
                },
                Some(Outdated::HunkGone),
            )]
        );

        // 4. Target hunk removed -> falls back to File, marked HunkGone.
        let local_removed = [now("c4", "p1", &[], SECOND_REMOVED, "diff3")];
        assert_eq!(
            shown(&projected(&sent, &["same"], &local_removed, &on_hunk1)),
            [(
                Place::File {
                    local: 0,
                    path: "f.c".into(),
                },
                Some(Outdated::HunkGone),
            )]
        );

        // 5. File gone -> falls back to Patch, marked FileGone.
        let local_other = [now("c5", "p1", &[], &change("other.c"), "diff4")];
        assert_eq!(
            shown(&projected(&sent, &["same"], &local_other, &on_hunk1)),
            [(Place::Patch { local: Some(0) }, Some(Outdated::FileGone))]
        );
    }
}
