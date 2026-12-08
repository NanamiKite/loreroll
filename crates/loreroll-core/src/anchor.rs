//! Placing each review reply against the line of the patch it talks about.
//!
//! A reply is read as alternating quoted blocks and runs of new text; each run is one comment and
//! belongs to the block quoted right above it. The block is looked up line by line in an index of
//! the series, and a comment lands on a line only when the block names that line on its own or
//! settles it with its surroundings. Everything else stays where it is certain: the file, the
//! patch or the series.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::diff::{is_diff_meta, quoted_file, quoted_files, quoted_hunk};
use crate::mail::{BodyLine, Mail, clean_msgid};
use crate::model::{
    Anchor, AnchorTarget, AnchoredComment, AnchoredThread, CommentKey, DiffLineId, LineKind,
    MessageSection, MsgId, PatchFallback, PatchLine, SeriesSnapshot, ThreadOrigin, Trailer,
};
use crate::series::{Binding, Subject, Thread, parse_subject};
use crate::text;

/// Diff lines a lockstep walk may step over, in each direction.
const MAX_SKIPS: u8 = 2;
/// Maximum uninterrupted quoted code lines treated as a pinpoint line reference.
/// Longer unsplit blocks fall back to the file or patch rather than landing on the last line.
const MAX_INLINE_QUOTE_LINES: usize = 4;
/// Lines shorter than this name no earlier comment: every reviewer writes "Thanks,".
const MIN_PROSE_LEN: usize = 12;
/// Only a long line is looked for inside a comment, for clients that rewrap what they quote.
const MIN_REWRAP_LEN: usize = 24;
/// The kept end of a cut line must be this long to name a line on its own.
const MIN_TAIL_LEN: usize = 16;
/// Characters under which the ends of lines are filed.
const TAIL_KEY: usize = 16;
/// How many mails back a reply repeats what other people wrote, when its client dropped the
/// quote markers. It repeats the mail it answers, or one just above that.
const MAX_BORROWED_FROM: usize = 8;
/// How many mails back a quoted paragraph of a comment comes from. A discussion nested deeper
/// than this quotes what was said just above it.
const MAX_QUOTED_COMMENTS: usize = 16;

/// Places every reply of a thread. The series are built here, so that the line ids the anchors
/// name and the line ids the series carries come from one count.
pub fn anchor_thread(thread: &Thread, origin: ThreadOrigin) -> AnchoredThread {
    let mut next_id = DiffLineId::FIRST;
    let mut series = thread.build_series(&mut next_id);
    let bindings = thread.binding(&series);
    let owners: HashSet<MsgId> = series
        .iter()
        .flat_map(|snapshot| {
            std::iter::once(&snapshot.root).chain(snapshot.patches.iter().map(|patch| &patch.msgid))
        })
        .cloned()
        .collect();
    for snapshot in &mut series {
        let cover = thread
            .position(&snapshot.root)
            .map(|at| &thread.mails[at])
            .filter(|_| {
                snapshot
                    .patches
                    .iter()
                    .all(|patch| patch.msgid != snapshot.root)
            });
        snapshot.trailers = cover.map_or_else(Vec::new, |mail| {
            own_trailers(&cover_lines(mail), &snapshot.root, &mail.from)
        });
        for patch in &mut snapshot.patches {
            patch.trailers = own_trailers(&patch.message, &patch.msgid, &patch.author);
        }
    }
    let mut review = Review {
        thread,
        series: &series,
        index: Index::build(&series),
        comments: Vec::new(),
        texts: Vec::new(),
        written: RefCell::new(HashMap::new()),
        by_mail: HashMap::new(),
        trailers: Vec::new(),
    };
    for at in thread.order() {
        let mail = &thread.mails[at];
        // A patch mailed again under its number lost its place in the series, and is no
        // comment either: nothing it says is reviewed.
        let superseded = matches!(parse_subject(&mail.subject), Subject::Patch(_));
        if !owners.contains(&mail.msgid) && !superseded {
            review.review(at, bindings[at]);
        }
    }
    let Review {
        comments, trailers, ..
    } = review;
    for (trailer, binding) in trailers {
        // A reply that belongs to no series of the thread, as one whose parent is missing
        // from a thread holding several versions, has its word kept for the newest.
        let newest = series
            .len()
            .checked_sub(1)
            .and_then(|last| u16::try_from(last).ok());
        if let Some(snapshot) = binding.series.or(newest).map(|s| &mut series[s as usize]) {
            let patch = binding
                .patch_no
                .and_then(|no| snapshot.patches.iter().position(|p| p.patch_no == no));
            match patch {
                Some(patch) => snapshot.patches[patch].trailers.push(trailer),
                None => snapshot.trailers.push(trailer),
            }
        }
    }
    AnchoredThread {
        origin,
        series,
        comments,
    }
}

/// The cover letter down to the `---`, one entry per line.
fn cover_lines(mail: &Mail) -> Vec<String> {
    mail.body
        .iter()
        .filter(|line| line.depth == 0)
        .take_while(|line| line.text != "---")
        .map(|line| line.text.clone())
        .collect()
}

/// The trailers a mail carries at the very end of its text. They stay in the text, so that a
/// reply can still be placed against them.
fn own_trailers(lines: &[String], msgid: &MsgId, author: &Arc<str>) -> Vec<Trailer> {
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

/// Where a quotable line sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// A line of a hunk, by its position among the patch's files, hunks and lines.
    Diff { file: u32, hunk: u32, line: u32 },
    /// A line of the commit message or of the notes below `---`.
    Prose {
        section: MessageSection,
        line_no: u32,
    },
}

struct Placed {
    series: u32,
    patch: u32,
    /// The `+`, `-` or context space is gone from `text`; `None` for prose.
    kind: Option<LineKind>,
    place: Place,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Series(u32),
    Patch(u32, u32),
}

/// Every line a reply can be placed against, in document order.
struct Index {
    lines: Vec<Placed>,
    exact: HashMap<String, Vec<u32>>,
    /// By the last [`TAIL_KEY`] characters of each line: for quotes cut in front.
    by_tail: HashMap<String, Vec<u32>>,
}

impl Index {
    fn build(series: &[SeriesSnapshot]) -> Self {
        let mut index = Self {
            lines: Vec::new(),
            exact: HashMap::new(),
            by_tail: HashMap::new(),
        };
        for (s, snapshot) in series.iter().enumerate() {
            for (p, patch) in snapshot.patches.iter().enumerate() {
                let prose = [
                    (MessageSection::Message, &patch.message),
                    (MessageSection::Notes, &patch.notes),
                ];
                for (section, lines) in prose {
                    for (line_no, text) in lines.iter().enumerate() {
                        index.add(Placed {
                            series: s as u32,
                            patch: p as u32,
                            kind: None,
                            place: Place::Prose {
                                section,
                                line_no: line_no as u32,
                            },
                            text: text::normalize(text),
                        });
                    }
                }
                for (file, diff) in patch.files.iter().enumerate() {
                    for (hunk, lines) in diff.hunks.iter().enumerate() {
                        for (line, text) in lines.lines.iter().enumerate() {
                            index.add(Placed {
                                series: s as u32,
                                patch: p as u32,
                                kind: Some(text.kind),
                                place: Place::Diff {
                                    file: file as u32,
                                    hunk: hunk as u32,
                                    line: line as u32,
                                },
                                text: text::normalize(&text.text),
                            });
                        }
                    }
                }
            }
        }
        index
    }

    fn add(&mut self, placed: Placed) {
        let id = self.lines.len() as u32;
        let text = placed.text.as_str();
        // Empty lines are everywhere; they only ever confirm a neighbour.
        if !text.is_empty() {
            self.exact.entry(placed.text.clone()).or_default().push(id);
            if text.chars().count() >= TAIL_KEY {
                let key: String = text.chars().rev().take(TAIL_KEY).collect();
                self.by_tail.entry(key).or_default().push(id);
            }
        }
        self.lines.push(placed);
    }

    /// The range of line ids a scope covers. Document order keeps every scope contiguous.
    fn range(&self, scope: Scope) -> (u32, u32) {
        let first_after = |series: u32, patch: Option<u32>| {
            self.lines
                .partition_point(|placed| (placed.series, Some(placed.patch)) < (series, patch))
                as u32
        };
        match scope {
            Scope::Series(s) => (first_after(s, None), first_after(s + 1, None)),
            Scope::Patch(s, p) => (first_after(s, Some(p)), first_after(s, Some(p + 1))),
        }
    }

    fn postings(&self, text: &str, scope: Scope) -> &[u32] {
        let Some(all) = self.exact.get(text) else {
            return &[];
        };
        let (lo, hi) = self.range(scope);
        let first = all.partition_point(|&id| id < lo);
        let last = all.partition_point(|&id| id < hi);
        &all[first..last]
    }

    /// Line ids whose text ends like the kept end of a cut line.
    fn tails(&self, text: &str) -> &[u32] {
        let key: String = text.chars().rev().take(TAIL_KEY).collect();
        self.by_tail.get(&key).map_or(&[], Vec::as_slice)
    }

    /// Whether two neighbouring line ids belong to the same hunk, or the same prose section.
    fn adjacent(&self, a: u32, b: u32) -> bool {
        let places = (self.lines[a as usize].place, self.lines[b as usize].place);
        let same_place = match places {
            (
                Place::Diff { file, hunk, .. },
                Place::Diff {
                    file: f, hunk: h, ..
                },
            ) => file == f && hunk == h,
            (Place::Prose { section, .. }, Place::Prose { section: o, .. }) => section == o,
            _ => false,
        };
        same_place && self.patch_of(a) == self.patch_of(b)
    }

    fn patch_of(&self, id: u32) -> (u32, u32) {
        (
            self.lines[id as usize].series,
            self.lines[id as usize].patch,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Text that may name a line of the series.
    Code,
    /// An empty line: it confirms its neighbours but names nothing.
    Blank,
    /// Text was cut out here, so what is below no longer meets the patch line for line.
    Omission,
    /// An attribution, a pasted mail header, or a diff header.
    Skip,
}

struct QuoteLine {
    text: String,
    /// The `+` or `-` the quote kept in front of the line.
    sigil: Option<LineKind>,
    /// The line with its `+` or `-`: the marker may belong to the text, as in a list item
    /// of the commit message.
    whole: Option<String>,
    /// Text was cut out in front, so only the end of the line is left.
    tail: bool,
    /// No letter, digit or underscore, as in `{` or `};`: such a line confirms, but never alone.
    bare: bool,
    role: Role,
}

/// The file and the hunk a quoted diff header names.
#[derive(Default, Clone)]
struct Lock {
    old: Option<String>,
    new: Option<String>,
    hunk: Option<(u32, u32, u32, u32)>,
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

fn read_quote(quoted: &[String]) -> (Vec<QuoteLine>, Vec<(usize, Lock)>) {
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
fn lock_before(headers: &[(usize, Lock)], before: usize) -> Lock {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Spot {
    series: u32,
    patch: u32,
    place: Place,
}

#[derive(Default)]
struct MailState {
    /// The line the last comment of the mail was placed on.
    cursor: Option<u32>,
    last: Option<Spot>,
}

/// What looking a quoted block up ended in.
enum Found {
    Line {
        id: u32,
        /// Position in the quote of the line the comment lands on.
        anchor_at: usize,
        /// Whether the anchored line itself has a single place in the scope.
        unique: bool,
        /// Whether equally scoring matches existed in another hunk before `settle`.
        multi_hunk_tie: bool,
        /// Whether equally scoring matches existed in another file before `settle`.
        multi_file_tie: bool,
    },
    /// Several places match equally well: none of them may be picked.
    Tied(Vec<u32>),
}

struct Review<'a> {
    thread: &'a Thread,
    series: &'a [SeriesSnapshot],
    index: Index,
    comments: Vec<AnchoredComment>,
    /// The text of each comment as it is compared against quoted lines.
    texts: Vec<(Vec<String>, String)>,
    /// What a mail says, line by line, as quotes are compared to it. Made the first time a
    /// reply needs the mail, which few mails ever are.
    written: RefCell<HashMap<usize, Arc<Vec<String>>>>,
    /// The comments of each mail that has been placed, by the mail's position.
    by_mail: HashMap<usize, Vec<usize>>,
    trailers: Vec<(Trailer, Binding)>,
}

impl Review<'_> {
    fn review(&mut self, at: usize, binding: Binding) {
        let mail = &self.thread.mails[at];
        let lineage: Vec<usize> = self.thread.ancestors(at).collect();
        // Only an ancestor that already carries placed comments can be quoted back, and only
        // one near enough.
        let ancestors: Vec<usize> = lineage
            .iter()
            .copied()
            .filter(|anc| self.by_mail.contains_key(anc))
            .take(MAX_QUOTED_COMMENTS)
            .collect();
        let foreign = self.foreign_lines(mail, &lineage);
        let segments = segments(mail, &foreign);
        let last_text = segments.iter().rposition(|segment| has_text(&segment.run));
        let mut state = MailState::default();
        let mut quoted: Vec<String> = Vec::new();
        let mut own = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let clean_id = clean_msgid(mail.msgid.as_str()).unwrap_or_else(|| mail.msgid.clone());
        for (n, segment) in segments.into_iter().enumerate() {
            quoted.extend(segment.quoted);
            let mut run = segment.run;
            if last_text == Some(n) {
                self.trailers
                    .extend(take_trailers(&mut run).into_iter().map(|(tag, value)| {
                        (
                            Trailer {
                                tag,
                                value,
                                from_msgid: mail.msgid.clone(),
                                author: mail.from.clone(),
                            },
                            binding,
                        )
                    }));
            }
            quoted.extend(take_borrowed(&mut run, &foreign));
            if !has_text(&run) {
                continue;
            }
            let anchor = if quoted.is_empty() {
                self.general(binding, PatchFallback::TopPosting)
            } else {
                self.place(&quoted, binding, &ancestors, &mut state)
            };
            let body = comment_text(&run);
            let segment_no = own.len();
            let digest = comment_digest(&quoted, &body);
            let occ = seen.entry(digest.clone()).or_insert(0);
            let occurrence = *occ;
            *occ += 1;
            let comment_key = CommentKey::new(format!("{clean_id}#{digest}#{occurrence}"));
            own.push(self.comments.len());
            self.texts.push(as_quoted(&body));
            self.comments.push(AnchoredComment {
                msgid: mail.msgid.clone(),
                segment: segment_no,
                comment_key,
                in_reply_to: mail.in_reply_to.clone(),
                author: mail.from.clone(),
                date: mail.date,
                anchor,
                text: body,
            });
            quoted.clear();
        }
        if !own.is_empty() {
            self.by_mail.insert(at, own);
        }
    }

    /// Lines of the mail's ancestors that other people wrote. The reviewer's own words repeat
    /// between their mails and prove nothing.
    fn foreign_lines(&self, mail: &Mail, lineage: &[usize]) -> HashSet<String> {
        lineage
            .iter()
            .copied()
            .filter(|&anc| self.thread.mails[anc].from != mail.from)
            .take(MAX_BORROWED_FROM)
            .map(|anc| self.written(anc))
            .flat_map(|lines| lines.iter().cloned().collect::<Vec<_>>())
            .collect()
    }

    fn written(&self, at: usize) -> Arc<Vec<String>> {
        self.written
            .borrow_mut()
            .entry(at)
            .or_insert_with(|| Arc::new(lines_written(&self.thread.mails[at])))
            .clone()
    }

    fn general(&self, binding: Binding, fallback: PatchFallback) -> Anchor {
        let Some(series) = binding.series else {
            return Anchor::series(None);
        };
        binding.patch_no.map_or_else(
            || Anchor::series(Some(series)),
            |patch_no| Anchor::patch(series, patch_no, fallback),
        )
    }

    /// Places one comment against the block quoted above it.
    fn place(
        &self,
        quoted: &[String],
        binding: Binding,
        ancestors: &[usize],
        state: &mut MailState,
    ) -> Anchor {
        let Some(series) = binding.series else {
            return Anchor::series(None);
        };
        let (lines, headers) = read_quote(quoted);
        let mentions_code = lines.iter().any(|line| line.role == Role::Code);
        let prose = self.prose_hits(&lines, ancestors);
        let bound = binding.patch_no.and_then(|no| {
            self.series[series as usize]
                .patches
                .iter()
                .position(|patch| patch.patch_no == no)
        });
        // Nearest to the comment first: what it follows is what it is about.
        for at in (0..lines.len()).rev() {
            let line = &lines[at];
            if line.role != Role::Code || line.bare {
                continue;
            }
            let found = self.candidates(line, Scope::Series(u32::from(series)));
            if found.is_empty() {
                if let Some(comment) = prose[at] {
                    return Anchor::inherited(&self.comments[comment].anchor);
                }
                continue;
            }
            // A reply quotes the patch it answers; code found elsewhere in the series is less
            // sure of its place.
            let scope = match bound {
                Some(p)
                    if found
                        .iter()
                        .any(|&id| self.index.patch_of(id) == (u32::from(series), p as u32)) =>
                {
                    Scope::Patch(u32::from(series), p as u32)
                }
                _ => Scope::Series(u32::from(series)),
            };
            let elsewhere = !matches!(scope, Scope::Patch(..)) && bound.is_some();
            return match self.locate(&lines, &headers, at, scope, state) {
                Found::Line {
                    id,
                    anchor_at,
                    unique,
                    multi_hunk_tie,
                    multi_file_tie,
                } => {
                    if self.is_whole_block(&lines, anchor_at, id) {
                        let anchor = self.block_anchor(
                            &lines,
                            &headers,
                            id,
                            scope,
                            binding,
                            multi_hunk_tie,
                            multi_file_tie,
                        );
                        // Only advance the cursor when the block uniquely resolved to the hunk
                        // shown to the reader; an ambiguous fallback to File/Patch must not steer
                        // later `resolved_by_context` tie-breaking.
                        if matches!(anchor.target(), AnchorTarget::Hunk { .. }) {
                            state.cursor = Some(id);
                            state.last = Some(self.spot(id));
                        }
                        return anchor;
                    }
                    state.cursor = Some(id);
                    state.last = Some(self.spot(id));
                    let truncated = lines[anchor_at + 1..]
                        .iter()
                        .any(|line| line.role == Role::Omission);
                    self.line_anchor(id, unique && !elsewhere, truncated)
                }
                Found::Tied(ids) => self.tied_anchor(&ids, series, binding),
            };
        }
        self.general(
            binding,
            if mentions_code {
                PatchFallback::QuoteNotFound
            } else {
                PatchFallback::TopPosting
            },
        )
    }

    /// Looks the quote up from its line `tail`, and settles where it lands.
    fn locate(
        &self,
        lines: &[QuoteLine],
        headers: &[(usize, Lock)],
        tail: usize,
        scope: Scope,
        state: &MailState,
    ) -> Found {
        let evidence: Vec<Evidence> = lines
            .iter()
            .map(|line| self.evidence(line, scope))
            .collect();
        let everywhere = self.candidates(&lines[tail], scope);
        let lock = lock_before(headers, tail);
        let locked: Vec<u32> = everywhere
            .iter()
            .copied()
            .filter(|&id| self.in_lock(id, &lock))
            .collect();
        let starts = if locked.is_empty() {
            &everywhere
        } else {
            &locked
        };
        // A comment follows its quote, so it sits under the last line of code the quote ends
        // with. Each place that line has gets the weight of the whole quote as seen from
        // there, and whether the anchored line itself is unique in the scope.
        let mut places: Vec<(u32, usize, f32, bool)> = Vec::with_capacity(starts.len());
        for &start in starts {
            let (hits, score) = self.lockstep(lines, &evidence, tail, start);
            let (anchor_at, anchor) = last_code_hit(&hits, lines).unwrap_or((tail, start));
            let unique = self.is_unique_tail(&hits, lines, anchor_at, &evidence);
            places.push((anchor, anchor_at, score, unique));
        }
        let best = places.iter().map(|place| place.2).fold(0.0_f32, f32::max);
        let mut leaders: Vec<(u32, usize, bool)> = places
            .iter()
            .filter(|place| place.2 >= best - 1e-6)
            .map(|place| (place.0, place.1, place.3))
            .collect();
        let first_spot = self.spot(leaders[0].0);
        let multi_hunk_tie = leaders
            .iter()
            .any(|&(id, _, _)| !same_hunk(self.spot(id), first_spot));
        let multi_file_tie = leaders
            .iter()
            .any(|&(id, _, _)| !same_file(self.spot(id), first_spot));
        let settled = leaders.len() > 1 && self.settle(&mut leaders, state);
        if leaders.len() != 1 {
            return Found::Tied(leaders.into_iter().map(|leader| leader.0).collect());
        }
        Found::Line {
            id: leaders[0].0,
            anchor_at: leaders[0].1,
            unique: leaders[0].2 && !settled,
            multi_hunk_tie,
            multi_file_tie,
        }
    }

    /// Steps through the quote from `start`, matching each following and each preceding line
    /// against the series, and returns the matches with the weight they carry.
    fn lockstep(
        &self,
        lines: &[QuoteLine],
        evidence: &[Evidence],
        tail: usize,
        start: u32,
    ) -> (Vec<(usize, u32)>, f32) {
        let mut hits = vec![(tail, start)];
        let mut score = evidence[tail].weight;
        for direction in [1_isize, -1] {
            let (mut at, mut id, mut skips) = (tail, start as usize, 0_u8);
            while skips <= MAX_SKIPS {
                let Some(next_at) = at.checked_add_signed(direction) else {
                    break;
                };
                let Some(line) = lines.get(next_at) else {
                    break;
                };
                if !matches!(line.role, Role::Code | Role::Blank) {
                    break;
                }
                let hit = (0..=(MAX_SKIPS - skips)).find_map(|skipped| {
                    let next = id.checked_add_signed(direction * (skipped as isize + 1))?;
                    (next < self.index.lines.len()
                        && self.index.adjacent(id as u32, next as u32)
                        && self.fits(next as u32, line))
                    .then_some((next, skipped))
                });
                let Some((next, skipped)) = hit else {
                    break;
                };
                skips += skipped;
                score += evidence[next_at].weight;
                hits.push((next_at, next as u32));
                id = next;
                at = next_at;
            }
        }
        hits.sort_unstable();
        (hits, score)
    }

    /// Whether the anchored last line itself has a single place in the scope, without
    /// borrowing uniqueness from any earlier line of the quote.
    fn is_unique_tail(
        &self,
        hits: &[(usize, u32)],
        lines: &[QuoteLine],
        anchor_at: usize,
        evidence: &[Evidence],
    ) -> bool {
        if lines[anchor_at + 1..]
            .iter()
            .any(|line| line.role == Role::Code)
        {
            return false;
        }
        let end = hits.len() - 1;
        let mut start = end;
        while start > 0 && meets_line_for_line(hits[start - 1], hits[start]) {
            start -= 1;
        }
        let run = &hits[start..=end];
        // Code right above the run that met nothing says the quote, as quoted, is not what
        // stands here: its lines may lie in another patch.
        if run[0].0 > 0 && lines[run[0].0 - 1].role == Role::Code {
            return false;
        }
        evidence[anchor_at].unique
    }

    /// Breaks a tie with what the mail settled before: successive comments tend to stay in one
    /// hunk, and reviewers work down the patch.
    fn settle(&self, leaders: &mut Vec<(u32, usize, bool)>, state: &MailState) -> bool {
        let near_last = |near: fn(Spot, Spot) -> bool| -> Option<(u32, usize, bool)> {
            let last = state.last?;
            only(
                leaders
                    .iter()
                    .copied()
                    .filter(|&(id, _, _)| near(self.spot(id), last)),
            )
        };
        let after_cursor = || {
            let cursor = state.cursor?;
            only(leaders.iter().copied().filter(|&(id, _, _)| id >= cursor))
        };
        let winner = near_last(same_hunk)
            .or_else(|| near_last(same_file))
            .or_else(after_cursor);
        let Some(winner) = winner else {
            return false;
        };
        *leaders = vec![winner];
        true
    }

    /// Every line of the series the quoted line can be.
    fn candidates(&self, line: &QuoteLine, scope: Scope) -> Vec<u32> {
        if line.role != Role::Code {
            return Vec::new();
        }
        let shaped = |ids: &[u32]| -> Vec<u32> {
            ids.iter()
                .copied()
                .filter(|&id| self.shaped(id, line))
                .collect()
        };
        let mut ids = shaped(self.index.postings(&line.text, scope));
        if ids.is_empty() && line.tail {
            let (lo, hi) = self.index.range(scope);
            ids = shaped(self.index.tails(&line.text));
            ids.retain(|id| (lo..hi).contains(id));
        }
        if ids.is_empty()
            && let Some(whole) = &line.whole
        {
            ids = self.index.postings(whole, scope).to_vec();
        }
        // A `+` or `-` the quote kept tells an added line from a removed one.
        let strict: Vec<u32> = ids
            .iter()
            .copied()
            .filter(|&id| self.fits(id, line))
            .collect();
        if strict.is_empty() { ids } else { strict }
    }

    fn evidence(&self, line: &QuoteLine, scope: Scope) -> Evidence {
        if line.role != Role::Code || line.bare {
            return Evidence {
                weight: 0.0,
                unique: false,
            };
        }
        let found = self.candidates(line, scope).len();
        let weight = match (found, line.tail) {
            (0, _) => 0.0,
            (found, true) => 0.5 / found as f32,
            (found, false) => 1.0 / found as f32,
        };
        Evidence {
            weight,
            unique: !line.tail && found == 1,
        }
    }

    /// Whether the quoted text has the shape of the line at `id`.
    fn shaped(&self, id: u32, line: &QuoteLine) -> bool {
        let text = self.index.lines[id as usize].text.as_str();
        let long_enough = line.text.chars().count() >= MIN_TAIL_LEN;
        if !line.tail {
            return text == line.text;
        }
        long_enough && text.ends_with(&line.text)
    }

    fn fits(&self, id: u32, line: &QuoteLine) -> bool {
        let placed = &self.index.lines[id as usize];
        let keeps_marker = line.sigil.is_none_or(|kind| placed.kind == Some(kind));
        (self.shaped(id, line) && keeps_marker)
            || line.whole.as_deref() == Some(placed.text.as_str())
    }

    fn in_lock(&self, id: u32, lock: &Lock) -> bool {
        let placed = &self.index.lines[id as usize];
        let Place::Diff { file, hunk, .. } = placed.place else {
            return false;
        };
        let patch = &self.series[placed.series as usize].patches[placed.patch as usize];
        let diff = &patch.files[file as usize];
        if let Some(wanted) = lock.hunk {
            let hunk = &diff.hunks[hunk as usize];
            if (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count,
            ) != wanted
            {
                return false;
            }
        }
        let names = |wanted: &Option<String>| {
            wanted.as_ref().is_some_and(|wanted| {
                diff.path == *wanted || diff.old_path.as_ref() == Some(wanted)
            })
        };
        (lock.old.is_none() && lock.new.is_none()) || names(&lock.old) || names(&lock.new)
    }

    fn spot(&self, id: u32) -> Spot {
        let placed = &self.index.lines[id as usize];
        Spot {
            series: placed.series,
            patch: placed.patch,
            place: placed.place,
        }
    }

    fn line_anchor(&self, id: u32, unique: bool, truncated: bool) -> Anchor {
        let placed = &self.index.lines[id as usize];
        let patch = &self.series[placed.series as usize].patches[placed.patch as usize];
        let line = match placed.place {
            Place::Diff { file, hunk, line } => PatchLine::Diff {
                path: patch.files[file as usize].path.clone(),
                line: patch.files[file as usize].hunks[hunk as usize].lines[line as usize].id,
            },
            Place::Prose { section, line_no } => PatchLine::Message { section, line_no },
        };
        let (series, patch_no) = (placed.series as u16, patch.patch_no);
        if truncated {
            return Anchor::truncated_line(series, patch_no, line);
        }
        if unique {
            Anchor::high_line(series, patch_no, line)
        } else {
            Anchor::medium_line(series, patch_no, line)
        }
    }

    /// Whether the quote covers a whole hunk or more than [`MAX_INLINE_QUOTE_LINES`]
    /// uninterrupted lines, so the comment belongs to the block rather than to its last line.
    fn is_whole_block(&self, lines: &[QuoteLine], anchor_at: usize, id: u32) -> bool {
        let after_omission = lines[..=anchor_at]
            .iter()
            .rposition(|line| line.role == Role::Omission)
            .map_or(0, |at| at + 1);
        let before_trailing_omission = lines[anchor_at + 1..]
            .iter()
            .position(|line| line.role == Role::Omission)
            .map_or(lines.len(), |offset| anchor_at + 1 + offset);
        let unsplit_code = lines[after_omission..before_trailing_omission]
            .iter()
            .filter(|line| line.role == Role::Code)
            .count();
        if unsplit_code > MAX_INLINE_QUOTE_LINES {
            return true;
        }
        if unsplit_code <= 1 {
            return false;
        }
        let placed = &self.index.lines[id as usize];
        let Place::Diff { file, hunk, line } = placed.place else {
            return false;
        };
        let patch = &self.series[placed.series as usize].patches[placed.patch as usize];
        let hunk_len = patch.files[file as usize].hunks[hunk as usize].lines.len();
        let hunk_start = id - line;
        let total_code = lines.iter().filter(|l| l.role == Role::Code).count();
        let mut hunk_non_blank = 0usize;
        let mut covered = 0usize;
        for offset in 0..hunk_len {
            let hid = hunk_start + offset as u32;
            if self.index.lines[hid as usize].text.is_empty() {
                continue;
            }
            hunk_non_blank += 1;
            if lines
                .iter()
                .any(|quoted| quoted.role == Role::Code && self.fits(hid, quoted))
            {
                covered += 1;
            }
        }
        let covered = covered.min(total_code);
        hunk_non_blank >= MAX_INLINE_QUOTE_LINES && covered * 3 >= hunk_non_blank * 2
    }

    /// Places a whole-block quote on its hunk when it uniquely stays within one hunk, on its
    /// file when it stays within one file across hunks, or at the top of the patch when it spans
    /// files or quotes the commit message.
    #[allow(clippy::too_many_arguments)]
    fn block_anchor(
        &self,
        lines: &[QuoteLine],
        headers: &[(usize, Lock)],
        id: u32,
        scope: Scope,
        binding: Binding,
        multi_hunk_tie: bool,
        multi_file_tie: bool,
    ) -> Anchor {
        let placed = &self.index.lines[id as usize];
        let Place::Diff { file, hunk, .. } = placed.place else {
            return self.general(binding, PatchFallback::QuotedBlock);
        };
        let patch = &self.series[placed.series as usize].patches[placed.patch as usize];
        let diff = &patch.files[file as usize];
        let matches_file = |lock: &Lock| {
            let names = |wanted: &Option<String>| {
                wanted.as_ref().is_some_and(|wanted| {
                    diff.path == *wanted || diff.old_path.as_ref() == Some(wanted)
                })
            };
            names(&lock.old) || names(&lock.new)
        };
        let file_headers: Vec<(usize, &Lock)> = headers
            .iter()
            .filter(|(_, lock)| lock.old.is_some() || lock.new.is_some())
            .map(|(at, lock)| (*at, lock))
            .collect();
        let header_elsewhere = file_headers.iter().any(|(_, lock)| !matches_file(lock));
        let before_first_file = file_headers.first().is_some_and(|&(first_at, _)| {
            headers
                .iter()
                .any(|(at, lock)| *at < first_at && lock.hunk.is_some())
                || lines[..first_at]
                    .iter()
                    .any(|line| line.role == Role::Code && !self.candidates(line, scope).is_empty())
        });
        let same_file = |cid: u32| {
            let other = &self.index.lines[cid as usize];
            other.series == placed.series
                && other.patch == placed.patch
                && matches!(other.place, Place::Diff { file: f, .. } if f == file)
        };
        let code_elsewhere = lines.iter().any(|line| {
            if line.role != Role::Code || line.bare {
                return false;
            }
            let cands = self.candidates(line, scope);
            !cands.is_empty() && !cands.iter().any(|&cid| same_file(cid))
        });
        if multi_file_tie || header_elsewhere || before_first_file || code_elsewhere {
            return self.general(binding, PatchFallback::QuotedBlock);
        }
        let target_hunk = &diff.hunks[hunk as usize];
        let hunk_tuple = (
            target_hunk.old_start,
            target_hunk.old_count,
            target_hunk.new_start,
            target_hunk.new_count,
        );
        let hunk_headers: Vec<(usize, (u32, u32, u32, u32))> = headers
            .iter()
            .filter_map(|(at, lock)| lock.hunk.map(|h| (*at, h)))
            .collect();
        let hunk_header_elsewhere = hunk_headers.iter().any(|&(_, h)| h != hunk_tuple);
        let before_first_hunk = hunk_headers.first().is_some_and(|&(first_at, _)| {
            lines[..first_at]
                .iter()
                .any(|line| line.role == Role::Code && !self.candidates(line, scope).is_empty())
        });
        let same_hunk_id = |cid: u32| {
            let other = &self.index.lines[cid as usize];
            other.series == placed.series
                && other.patch == placed.patch
                && matches!(other.place, Place::Diff { file: f, hunk: h, .. } if f == file && h == hunk)
        };
        let code_other_hunk = lines.iter().any(|line| {
            if line.role != Role::Code || line.bare {
                return false;
            }
            let cands = self.candidates(line, scope);
            !cands.is_empty() && !cands.iter().any(|&cid| same_hunk_id(cid))
        });
        if !multi_hunk_tie && !hunk_header_elsewhere && !before_first_hunk && !code_other_hunk {
            return Anchor::quoted_hunk(
                placed.series as u16,
                patch.patch_no,
                diff.path.clone(),
                hunk,
            );
        }
        Anchor::quoted_file(placed.series as u16, patch.patch_no, diff.path.clone())
    }

    /// A block that fits several places names at least their file, when they share one.
    fn tied_anchor(&self, ids: &[u32], series: u16, binding: Binding) -> Anchor {
        let files: Vec<Option<(u32, u32, u32)>> = ids
            .iter()
            .map(|&id| match self.spot(id) {
                Spot {
                    series,
                    patch,
                    place: Place::Diff { file, .. },
                } => Some((series, patch, file)),
                _ => None,
            })
            .collect();
        let Some(first) = files.first().copied().flatten() else {
            return self.general(binding, PatchFallback::AmbiguousQuote);
        };
        if !files.iter().all(|file| *file == Some(first)) {
            return self.general(binding, PatchFallback::AmbiguousQuote);
        }
        let patch = &self.series[first.0 as usize].patches[first.1 as usize];
        Anchor::file(
            series,
            patch.patch_no,
            patch.files[first.2 as usize].path.clone(),
        )
    }

    /// For each quoted line, the earlier comment it repeats, if any.
    fn prose_hits(&self, lines: &[QuoteLine], ancestors: &[usize]) -> Vec<Option<usize>> {
        let mut hits = vec![None; lines.len()];
        // Quoting keeps the order, so each ancestor's comments are only searched forward.
        let mut reached = vec![0; ancestors.len()];
        for (at, line) in lines.iter().enumerate() {
            if line.role != Role::Code || line.tail || line.text.chars().count() < MIN_PROSE_LEN {
                continue;
            }
            for rank in 0..ancestors.len() {
                let comments = &self.by_mail[&ancestors[rank]];
                let found = comments[reached[rank]..]
                    .iter()
                    .enumerate()
                    .find(|(_, comment)| self.quotes(**comment, &line.text));
                if let Some((offset, &comment)) = found {
                    hits[at] = Some(comment);
                    reached[rank] += offset;
                    break;
                }
            }
        }
        hits
    }

    /// Whether a quoted line repeats a line of a comment's own text. A line the quoting client
    /// rewrapped is looked for inside the comment instead.
    fn quotes(&self, comment: usize, quoted: &str) -> bool {
        let (lines, whole) = &self.texts[comment];
        lines.iter().any(|line| line == quoted)
            || (quoted.len() >= MIN_REWRAP_LEN && whole.contains(quoted))
    }
}

#[derive(Clone, Copy)]
struct Evidence {
    /// `1 / places`: a line seen often over the scope says little.
    weight: f32,
    /// The line has one place in the scope.
    unique: bool,
}

/// The last line of code the walk confirmed, past the blank lines that may end the quote.
fn last_code_hit(hits: &[(usize, u32)], lines: &[QuoteLine]) -> Option<(usize, u32)> {
    hits.iter()
        .rev()
        .find(|&&(at, _)| lines[at].role == Role::Code)
        .copied()
}

fn same_hunk(a: Spot, b: Spot) -> bool {
    same_patch(a, b)
        && matches!(
            (a.place, b.place),
            (Place::Diff { file, hunk, .. }, Place::Diff { file: f, hunk: h, .. })
                if (file, hunk) == (f, h)
        )
}

fn same_file(a: Spot, b: Spot) -> bool {
    same_patch(a, b)
        && matches!(
            (a.place, b.place),
            (Place::Diff { file, .. }, Place::Diff { file: f, .. }) if file == f
        )
}

fn same_patch(a: Spot, b: Spot) -> bool {
    (a.series, a.patch) == (b.series, b.patch)
}

fn meets_line_for_line(below: (usize, u32), above: (usize, u32)) -> bool {
    above.0 == below.0 + 1 && above.1 == below.1 + 1
}

/// The only element, when there is exactly one.
fn only<T>(items: impl Iterator<Item = T>) -> Option<T> {
    let mut items = items;
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

#[derive(Default)]
struct Segment {
    /// Lines quoted since the comment before this one.
    quoted: Vec<String>,
    /// The reviewer's new text; an empty string is a blank line.
    run: Vec<String>,
}

fn segments(mail: &Mail, foreign: &HashSet<String>) -> Vec<Segment> {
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

fn has_text(run: &[String]) -> bool {
    run.iter().any(|line| !line.trim().is_empty())
}

/// The run without the blank lines around it.
fn comment_text(run: &[String]) -> String {
    let first = run.iter().position(|line| !line.trim().is_empty());
    let last = run.iter().rposition(|line| !line.trim().is_empty());
    run[first.unwrap_or(0)..=last.unwrap_or(0)].join("\n")
}

/// Takes the trailers off the end of a reply, where its last paragraph is nothing but trailers.
/// Prose in the same paragraph keeps every line of it in the comment.
fn take_trailers(run: &mut Vec<String>) -> Vec<(String, String)> {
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
fn take_borrowed(run: &mut Vec<String>, foreign_lines: &HashSet<String>) -> Vec<String> {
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
fn lines_written(mail: &Mail) -> Vec<String> {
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
fn as_quoted(text: &str) -> (Vec<String>, String) {
    (
        text.lines().map(text::normalize).collect(),
        text::normalize(text),
    )
}
