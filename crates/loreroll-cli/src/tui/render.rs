use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Arc;

use loreroll_core::model::{
    AnchorConfidence, AnchorReason, AnchorTarget, AnchoredComment, AnchoredThread, FileStatus,
    LineKind, MessageSection, SeriesSnapshot,
};
use loreroll_core::project::Outdated;
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::view::{CARD_TEXT, DIFF_TEXT, PROSE_TEXT, Row, View};

/// What a tab is shown as.
const TAB: &str = "    ";
/// Columns a patch title keeps before the author and the date give way to it.
const MIN_TITLE_WIDTH: usize = 24;

/// What a page says of the thread beyond what the thread holds: for a series on a branch,
/// which branch and which sent version's review; and per comment, whether it is ticked as
/// seen to and why it cannot stand where it was sent.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Sheet {
    /// The branch the series is on; `None` for a thread opened on its own.
    pub branch: Option<String>,
    /// The version whose review is shown.
    pub review_of: Option<u32>,
    /// Per comment of the thread, in its order.
    pub ticked: Vec<bool>,
    /// Per comment of the thread, in its order.
    pub outdated: Vec<Option<Outdated>>,
}

/// What the head of a card says of a comment beyond the comment, for a series on a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    /// Whether the comment is ticked as seen to.
    pub ticked: bool,
    /// Why it cannot stand where it was sent, when it cannot.
    pub outdated: Option<Outdated>,
}

impl Sheet {
    /// What the head of the comment's card says beyond the comment; `None` for a thread
    /// opened on its own, where nothing can be ticked.
    fn marks(&self, comment: usize) -> Option<Marks> {
        self.branch.as_ref().map(|_| Marks {
            ticked: self.ticked.get(comment).copied().unwrap_or(false),
            outdated: self.outdated.get(comment).copied().flatten(),
        })
    }
}

/// Breaks `text` into lines at most `width` cells wide, tabs shown as [`TAB`]. A word
/// wider than the line is cut, and an empty line stays one empty line.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let text = &expand(text);
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let (mut line, mut used) = (String::new(), 0);
        for (index, word) in paragraph.split(' ').enumerate() {
            let word_width = width_of(word);
            // The line breaks before a word that no longer fits, unless all it holds so
            // far is the indentation.
            let ahead = usize::from(index > 0);
            if used + ahead + word_width > width && line.chars().any(|c| c != ' ') {
                lines.push(std::mem::take(&mut line));
            } else if index > 0 {
                line.push(' ');
            }
            used = width_of(&line);
            if word_width <= width {
                line.push_str(word);
                used += word_width;
            } else {
                for c in word.chars() {
                    let cell = cells(c);
                    if used + cell > width && !line.is_empty() {
                        lines.push(std::mem::take(&mut line));
                        used = 0;
                    }
                    line.push(c);
                    used += cell;
                }
            }
        }
        lines.push(line);
    }
    lines
}

/// The first `width` cells of `text`, whole cells alone.
fn leading(text: &str, width: usize) -> Cow<'_, str> {
    let text = expand(text);
    let mut used = 0;
    let cut = text.char_indices().find_map(|(at, c)| {
        used += cells(c);
        (used > width).then_some(at)
    });
    match cut {
        Some(at) => Cow::Owned(text[..at].to_owned()),
        None => text,
    }
}

/// The first `width` cells of `text`, ending in an ellipsis when something was left out.
pub fn cut<'a>(text: &'a str, width: usize) -> Cow<'a, str> {
    if width_of(text) <= width {
        return Cow::Borrowed(text);
    }
    let mut kept = leading(text, width.saturating_sub(1)).into_owned();
    kept.push('…');
    Cow::Owned(kept)
}

/// A text as lines of `width` cells at most, each as wide as the widest of them: shown in
/// the middle of a page, it stands as one block, and not as lines each in the middle of
/// their own.
pub fn block(text: &str, width: usize) -> Vec<Line<'static>> {
    let lines = wrap(text, width);
    let widest = lines.iter().map(|line| width_of(line)).max().unwrap_or(0);
    lines
        .into_iter()
        .map(|line| {
            let mut padded = line;
            padded.push_str(&" ".repeat(widest - width_of(&padded)));
            Line::from(padded)
        })
        .collect()
}

/// Width in cells of a line of spans.
pub fn spanned_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| width_of(&span.content)).sum()
}

fn cells(c: char) -> usize {
    if c == '\t' {
        TAB.len()
    } else {
        c.width().unwrap_or(0)
    }
}

fn width_of(text: &str) -> usize {
    text.chars().map(cells).sum()
}

fn expand(text: &str) -> Cow<'_, str> {
    if text.contains('\t') {
        Cow::Owned(text.replace('\t', TAB))
    } else {
        Cow::Borrowed(text)
    }
}

/// `YYYY-MM-DD` of a unix timestamp, in UTC.
pub fn date(seconds: Option<i64>) -> String {
    let Some(seconds) = seconds else {
        return "?".to_string();
    };
    // Howard Hinnant's calendar. The year is counted from March, so the leap day is the last
    // day of it and every month before that day has a fixed length.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_phase = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_phase + 2) / 5 + 1;
    let month = if month_phase < 10 {
        month_phase + 3
    } else {
        month_phase - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

/// The part of a `From` header before the address.
fn name(author: &str) -> &str {
    author.split(" <").next().unwrap_or(author)
}

fn dimmed<'a>(text: impl Into<Cow<'a, str>>) -> Span<'a> {
    Span::styled(text, Style::new().add_modifier(Modifier::DIM))
}

fn dim(text: &'static str) -> Span<'static> {
    dimmed(text)
}

/// A line broken for a page `width` cells wide: what fits first, then what follows.
fn pieces(text: &str, wraps: bool, width: usize) -> (String, Vec<String>) {
    if !wraps {
        return (expand(text).into_owned(), Vec::new());
    }
    let mut chunks = wrap(text, width);
    let first = chunks.remove(0);
    (first, chunks)
}

/// A line number right-aligned in its column; nothing for a line the file does not have.
fn number(no: Option<u32>) -> String {
    no.map_or_else(|| " ".repeat(5), |no| format!("{no:>5}"))
}

/// The screen lines of one row. The mark in the first two columns names the selected row.
pub fn row_lines<'t>(
    view: &View,
    sheet: &Sheet,
    thread: &'t AnchoredThread,
    row: Row,
    selected: bool,
) -> Vec<Line<'t>> {
    let width = usize::from(view.width());
    let mark: Span<'static> = if selected {
        "› ".cyan().bold()
    } else {
        "  ".into()
    };
    let indent = spanned_width(std::slice::from_ref(&mark));
    let patch = thread
        .series
        .get(view.series())
        .and_then(|series| series.patches.get(view.patch()));
    let file = |index: usize| patch.and_then(|patch| patch.files.get(index));
    let mut screen: Vec<Vec<Span<'t>>> = Vec::new();
    match row {
        Row::PatchHeader => {
            let Some(series) = thread.series.get(view.series()) else {
                return Vec::new();
            };
            let Some(patch) = patch else {
                return Vec::new();
            };
            let title = if series.expected_patches > 1 {
                format!(
                    "[PATCH {}/{}] {}",
                    patch.patch_no, series.expected_patches, patch.subject
                )
            } else {
                format!("[PATCH] {}", patch.subject)
            };
            // The title is what the row is for. It keeps the room it needs, and the author
            // and the date give way when they would leave it less than a line's worth.
            let after = format!("  {} · {}", patch.author, date(patch.date));
            let rest = width.saturating_sub(indent + width_of("── "));
            let spare = rest.saturating_sub(width_of(&after));
            let mut spans = vec![mark, dim("── ")];
            if spare >= MIN_TITLE_WIDTH {
                spans.push(cut(&title, spare).into_owned().bold());
                spans.push(dimmed(after));
            } else {
                spans.push(cut(&title, rest).into_owned().bold());
            }
            screen.push(spans);
        }
        Row::Prose(section) => {
            let label = match section {
                MessageSection::Message => "commit message",
                MessageSection::Notes => "notes",
            };
            // The rule is one column wider than the text's, and a space follows the label.
            let used = PROSE_TEXT + width_of(label) + 2;
            screen.push(vec![
                mark,
                dim("── "),
                dimmed(label),
                dim(" "),
                dimmed("─".repeat(width.saturating_sub(used))),
            ]);
        }
        Row::Line(section, line_no) => {
            let lines = match section {
                MessageSection::Message => patch.map(|patch| &patch.message),
                MessageSection::Notes => patch.map(|patch| &patch.notes),
            };
            let Some(text) = lines.and_then(|lines| lines.get(line_no as usize)) else {
                return Vec::new();
            };
            let (first, rest) = pieces(text, view.wraps(), width - PROSE_TEXT);
            screen.push(vec![mark, dim("│ "), first.into()]);
            for piece in rest {
                screen.push(vec![dim("    "), piece.into()]);
            }
        }
        Row::File(index) => {
            let Some(file) = file(index) else {
                return Vec::new();
            };
            let from = file.old_path.as_deref().unwrap_or(&file.path);
            let note = match (file.status, file.binary) {
                (FileStatus::Added, _) => " (new)",
                (FileStatus::Deleted, _) => " (deleted)",
                (FileStatus::Renamed, _) => " (renamed)",
                (FileStatus::Copied, _) => " (copied)",
                (FileStatus::Modified, true) => " (binary)",
                (FileStatus::Modified, false) => "",
            };
            // A path is never wrapped: where a line starts is what tells the files apart.
            let room = width.saturating_sub(indent + width_of(note));
            let text = cut(&format!("diff --git a/{from} b/{}", file.path), room).into_owned();
            screen.push(vec![mark, text.cyan(), dim(note)]);
        }
        Row::Hunk(index, hunk) => {
            let Some(hunk) = file(index).and_then(|file| file.hunks.get(hunk)) else {
                return Vec::new();
            };
            let head = format!(
                "@@ -{},{} +{},{} @@ ",
                hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
            );
            let room = width.saturating_sub(indent + width_of(&head));
            let section = cut(hunk.section.as_deref().unwrap_or(""), room).into_owned();
            screen.push(vec![mark, head.cyan(), dimmed(section)]);
        }
        Row::Diff(index, hunk, line) => {
            let Some(line) = file(index)
                .and_then(|file| file.hunks.get(hunk))
                .and_then(|hunk| hunk.lines.get(line))
            else {
                return Vec::new();
            };
            let (sigil, style) = match line.kind {
                LineKind::Added => ("+", Style::new().fg(Color::Green)),
                LineKind::Removed => ("-", Style::new().fg(Color::Red)),
                LineKind::Context => (" ", Style::new()),
            };
            let (first, rest) = pieces(&line.text, view.wraps(), width - DIFF_TEXT);
            screen.push(vec![
                mark,
                dimmed(number(line.old_no)),
                dim(" "),
                dimmed(number(line.new_no)),
                dim(" │ "),
                Span::styled(sigil, style),
                " ".into(),
                Span::styled(first, style),
            ]);
            for piece in rest {
                screen.push(vec![
                    dimmed(format!("{}… ", " ".repeat(DIFF_TEXT - 2))),
                    Span::styled(piece, style),
                ]);
            }
        }
        Row::Top(comment) | Row::Card(comment) => {
            card(
                &mut screen,
                thread,
                &thread.comments[comment],
                view.is_folded(comment),
                mark,
                view.width(),
                sheet.marks(comment),
            );
        }
    }
    screen.into_iter().map(Line::from).collect()
}

/// A comment as a card: who wrote it and how sure its place is, then the text. A closed
/// card keeps one line.
fn card<'t>(
    screen: &mut Vec<Vec<Span<'t>>>,
    thread: &'t AnchoredThread,
    comment: &'t AnchoredComment,
    folded: bool,
    mark: Span<'static>,
    width: u16,
    marks: Option<Marks>,
) {
    let who = name(&comment.author);
    let reply = comment
        .in_reply_to
        .as_ref()
        .is_some_and(|parent| thread.comments.iter().any(|other| other.msgid == *parent));
    let mut head = vec![mark];
    if folded {
        let first = comment
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        head.push(dim("▸ "));
        if let Some(ticked) = marks.map(|marks| marks.ticked) {
            head.push(box_of(ticked));
        }
        head.push(who.to_string().bold());
        head.push(dim(": "));
        head.push(Span::raw(first));
        screen.push(fit(head, usize::from(width)));
        return;
    }
    let (confidence, color) = match comment.anchor.confidence() {
        AnchorConfidence::High => ("high", Color::Green),
        AnchorConfidence::Medium => ("medium", Color::Yellow),
        AnchorConfidence::Low => ("low", Color::DarkGray),
    };
    head.push(dim(if reply { "╭ ↳ " } else { "╭ " }));
    if let Some(ticked) = marks.map(|marks| marks.ticked) {
        head.push(box_of(ticked));
    }
    head.push(who.to_string().bold());
    head.push(dim(" · "));
    head.push(dimmed(date(comment.date)));
    head.push(dim(" · "));
    head.push(confidence.fg(color));
    head.push(dimmed(format!(" ({})", reason(comment.anchor.reason()))));
    match comment.anchor.target() {
        AnchorTarget::Patch { patch_no, .. } => {
            head.push(dimmed(format!(" · top of patch {patch_no}")));
        }
        AnchorTarget::Series { .. } => {}
        _ => {}
    }
    if let Some(outdated) = marks.and_then(|marks| marks.outdated) {
        head.push(dim(" · "));
        head.push(gone(outdated).yellow());
    }
    screen.push(fit(head, usize::from(width)));
    for piece in wrap(&comment.text, usize::from(width) - CARD_TEXT) {
        screen.push(vec![dim("  │ "), Span::raw(piece)]);
    }
    screen.push(vec![
        dim("  ╰"),
        dimmed("─".repeat(usize::from(width).saturating_sub(3))),
    ]);
}

/// The spans as far as `width` cells reach. The one the line cuts through is cut itself, and
/// ends in an ellipsis.
fn fit<'a>(spans: Vec<Span<'a>>, width: usize) -> Vec<Span<'a>> {
    let mut used = 0;
    let mut kept = Vec::with_capacity(spans.len());
    for mut span in spans {
        let cells = width_of(span.content.as_ref());
        if used + cells > width {
            let room = width.saturating_sub(used);
            if room > 0 {
                let shown = cut(&span.content, room).into_owned();
                span.content = shown.into();
                kept.push(span);
            }
            break;
        }
        used += cells;
        kept.push(span);
    }
    kept
}

/// The spans as far as `width` cells reach, and no further: where the line is cut through
/// one, it is cut, and nothing stands in for what is left out.
fn as_far<'a>(spans: Vec<Span<'a>>, width: usize) -> Vec<Span<'a>> {
    let mut used = 0;
    let mut kept = Vec::with_capacity(spans.len());
    for mut span in spans {
        let cells = width_of(span.content.as_ref());
        if used + cells > width {
            span.content = leading(&span.content, width.saturating_sub(used))
                .into_owned()
                .into();
            if !span.content.is_empty() {
                kept.push(span);
            }
            break;
        }
        used += cells;
        kept.push(span);
    }
    kept
}

/// Of the words among the spans, those that fit whole in `width` cells: how many, against
/// how many there are altogether, and where the last of them ends, in cells from the left.
/// The end is that of a word, and never of a separator on its own: none is left hanging
/// after a cut.
fn whole_words(spans: &[Span<'_>], width: usize) -> (usize, usize, usize) {
    let said: String = spans.iter().map(|span| span.content.as_ref()).collect();
    let text: String = expand(&said)
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    let separator = |token: &str| token.chars().all(|c| " ·|—–,;:".contains(c));
    let all = text.split_whitespace().count();
    let mut at = 0;
    let (mut words, mut end) = (0, 0);
    for token in text.split(' ') {
        if token.is_empty() {
            at += 1;
            continue;
        }
        let cells = width_of(token);
        if at + cells > width {
            break;
        }
        at += cells;
        words += 1;
        if !separator(token) {
            end = at;
        }
        at += 1;
    }
    (words, all, end)
}

/// Why a comment cannot stand where it was sent, for the head of its card.
fn gone(outdated: Outdated) -> &'static str {
    match outdated {
        Outdated::LineGone => "the line it was on is gone",
        Outdated::LineAmbiguous => "several lines read like the one it was on",
        Outdated::HunkGone => "its hunk changed or is gone",
        Outdated::FileGone => "its file is no longer changed",
        Outdated::PatchGone => "its patch is gone from the series",
    }
}

/// The box a card's head starts with: ticked when the comment is seen to.
fn box_of(ticked: bool) -> Span<'static> {
    if ticked {
        "[x] ".green().bold()
    } else {
        dim("[ ] ")
    }
}

/// Why a comment sits where it does, for the head of its card.
fn reason(reason: AnchorReason) -> &'static str {
    match reason {
        AnchorReason::UniqueQuote => "unique quote",
        AnchorReason::ResolvedByContext => "placed by context",
        AnchorReason::ReplyToComment => "reply to a comment",
        AnchorReason::ContextTruncated => "quote cut with [...]",
        AnchorReason::QuotedBlock => "quoted block",
        AnchorReason::SameFileAmbiguity => "several matching lines in this file",
        AnchorReason::TopPosting => "no quoted line",
        AnchorReason::QuoteNotFound => "quote not found in the patch",
        AnchorReason::AmbiguousQuote => "several matching lines",
        AnchorReason::Unbound => "the series as a whole",
    }
}

/// Per trailer tag of a series, how many different values it has. The trailers a patch
/// carries itself and those given in reply count once each.
fn trailer_counts(series: &SeriesSnapshot) -> Vec<(&str, usize)> {
    let mut tags: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let trailers = series
        .trailers
        .iter()
        .chain(series.patches.iter().flat_map(|patch| &patch.trailers));
    for trailer in trailers {
        tags.entry(&trailer.tag).or_default().insert(&trailer.value);
    }
    tags.into_iter()
        .map(|(tag, values)| (tag, values.len()))
        .collect()
}

/// The thread with every control character but the line break and the tab written out.
fn printable_thread(thread: &AnchoredThread) -> AnchoredThread {
    fn written(text: &mut String) {
        *text = printable(text);
    }
    fn named(author: &mut Arc<str>) {
        *author = Arc::from(printable(author.as_ref()));
    }

    let mut thread = thread.clone();
    for series in &mut thread.series {
        written(&mut series.subject);
        let trailers = series.trailers.iter_mut().chain(
            series
                .patches
                .iter_mut()
                .flat_map(|patch| patch.trailers.iter_mut()),
        );
        for trailer in trailers {
            written(&mut trailer.tag);
            written(&mut trailer.value);
            named(&mut trailer.author);
        }
        for patch in &mut series.patches {
            written(&mut patch.subject);
            named(&mut patch.author);
            patch.message.iter_mut().for_each(written);
            patch.notes.iter_mut().for_each(written);
            for file in &mut patch.files {
                written(&mut file.path);
                file.old_path.iter_mut().for_each(written);
                for hunk in &mut file.hunks {
                    hunk.section.iter_mut().for_each(written);
                    for line in &mut hunk.lines {
                        written(&mut line.text);
                    }
                }
            }
        }
    }
    for comment in &mut thread.comments {
        named(&mut comment.author);
        written(&mut comment.text);
    }
    thread
}

/// The text with every control character but the line break and the tab written out. Mail
/// is written by other people, and must not give the terminal commands.
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                format!("\\u{{{:x}}}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// The line above the column: what is shown, and what the series has collected.
pub fn overview<'t>(
    thread: &'t AnchoredThread,
    sheet: &'t Sheet,
    view: &View,
    width: u16,
) -> Line<'t> {
    let series = thread.series.get(view.series());
    let mut left = match series {
        Some(series) => masthead(
            sheet.branch.as_deref(),
            series.version,
            &series.subject,
            width,
        ),
        None => vec![dim(" "), dim("no patch series in this thread")],
    };
    if let Some(series) = series
        && series.patches.len() > 1
    {
        left.push(dimmed(format!(
            "  · patch {} of {}",
            view.patch() + 1,
            series.patches.len()
        )));
    }
    if let Some(version) = sheet.review_of {
        left.push(dimmed(format!("  · review of v{version}")));
    }
    let mut right = Vec::new();
    for (tag, count) in series.map(trailer_counts).unwrap_or_default() {
        right.push(dim(" · "));
        right.push(Span::raw(tag));
        right.push(dim(" "));
        right.push(count.to_string().bold());
    }
    bar(width, left, right, Gives::Right)
}

/// The line above a page that shows no column: of the series shown, its branch, the version
/// it works towards, and its title.
pub fn heading<'t>(branch: &'t str, revision: u32, subject: &str, width: u16) -> Line<'t> {
    bar(
        width,
        masthead(Some(branch), revision, subject, width),
        Vec::new(),
        Gives::Right,
    )
}

/// How a top line starts: the branch when the series is on one, the version the series works
/// towards, and its title.
fn masthead<'t>(branch: Option<&'t str>, version: u32, subject: &str, width: u16) -> Vec<Span<'t>> {
    let mut left = vec![dim(" ")];
    if let Some(branch) = branch {
        left.push(branch.cyan().bold());
        left.push(dim(" "));
    }
    left.push(format!("v{version} ").cyan().bold());
    left.push(Span::styled(
        cut(subject, usize::from(width) / 2).into_owned(),
        Style::new().add_modifier(Modifier::BOLD),
    ));
    left
}

/// The line below the column: how many comments the thread has, and of a series on a
/// branch how many are ticked and how many cannot stand where they were sent, else how sure
/// each of their places is; then what the program is doing.
pub fn status<'t>(
    thread: &'t AnchoredThread,
    sheet: &Sheet,
    state: Vec<Span<'t>>,
    width: u16,
) -> Line<'t> {
    let left = if sheet.branch.is_some() {
        let ticked = sheet.ticked.iter().filter(|ticked| **ticked).count();
        let outdated = sheet.outdated.iter().flatten().count();
        vec![
            dim(" loreroll · "),
            thread.comments.len().to_string().bold(),
            dim(" comments · "),
            ticked.to_string().bold(),
            dim(" ticked · "),
            outdated.to_string().yellow(),
            dim(" outdated "),
        ]
    } else {
        let mut counts = [0; 3];
        for comment in &thread.comments {
            counts[match comment.anchor.confidence() {
                AnchorConfidence::Low => 0,
                AnchorConfidence::Medium => 1,
                AnchorConfidence::High => 2,
            }] += 1;
        }
        let [low, medium, high] = counts;
        vec![
            dim(" loreroll · "),
            thread.comments.len().to_string().bold(),
            dim(" comments · "),
            high.to_string().fg(Color::Green),
            dim(" high · "),
            medium.to_string().fg(Color::Yellow),
            dim(" medium · "),
            low.to_string().fg(Color::DarkGray),
            dim(" low "),
        ]
    };
    bar(width, left, state, Gives::Left)
}

/// Which side of a bar gives way where its two sides meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gives {
    /// The left one, cut a cell short of the right, which stays whole: the line under the
    /// page keeps what it says of what the program is doing, and of why nothing was done.
    Left,
    /// The right one, as far as the left leaves room.
    Right,
}

/// One line of a bar: `left` from the left edge, `right` from the right. Where the two
/// meet, `gives` says which gives way.
pub fn bar<'t>(
    width: u16,
    mut left: Vec<Span<'t>>,
    right: Vec<Span<'t>>,
    gives: Gives,
) -> Line<'t> {
    let width = usize::from(width);
    let room = width.saturating_sub(spanned_width(&left));
    let taken = spanned_width(&right);
    if taken < room {
        left.push(" ".repeat(room - taken).into());
        left.extend(right);
        return Line::from(left);
    }
    if right.is_empty() {
        return Line::from(fit(left, width));
    }
    match gives {
        // The two sides meet: only as much of the right one as is left of the line fits.
        Gives::Right => {
            let style = right.first().map_or_else(Style::new, |span| span.style);
            let text: String = right.iter().map(|span| span.content.as_ref()).collect();
            left.push(Span::styled(cut(&text, room).into_owned(), style));
            Line::from(left)
        }
        // The two sides meet: the left one goes as far as its last whole word that has
        // room, a cell short of the right one — what is left out is whole words, and no
        // separator is left hanging after them. One with no room for its first three words
        // is left out altogether: `lor…` says nothing. A right one as long as the line is
        // cut itself.
        Gives::Left => {
            if taken >= width {
                return Line::from(fit(right, width));
            }
            let room = width - taken - 1;
            let (words, all, end) = whole_words(&left, room);
            let mut line = if words < 3.min(all) {
                Vec::new()
            } else {
                as_far(left, end)
            };
            line.push(" ".repeat(width - taken - spanned_width(&line)).into());
            line.extend(right);
            Line::from(line)
        }
    }
}

/// The action bar under the status line: what the keys of the mode are, each as `said` names
/// it — `p before sending` —, in the order the mode lists them, on one line where they fit
/// and on two where they do not. Where two lines do not hold them all, what is not `kept` —
/// no yes, no way out and no list of commands — is left out first.
pub fn actions(width: usize, said: &[(&str, bool)], style: Style) -> Vec<Line<'static>> {
    /// The texts as lines at most `width` cells wide, each text whole on one of them.
    fn lines(width: usize, texts: &[&str]) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::from(" ");
        for text in texts {
            if width_of(&line) + 3 + width_of(text) > width && line != " " {
                lines.push(std::mem::take(&mut line));
                line.push(' ');
            } else if line != " " {
                line.push_str(" · ");
            }
            line.push_str(text);
        }
        lines.push(line);
        lines
    }
    let texts = |kept: bool| -> Vec<&str> {
        said.iter()
            .filter(|(_, keeps)| !kept || *keeps)
            .map(|(text, _)| *text)
            .collect()
    };
    let mut shown = lines(width, &texts(false));
    if shown.len() > 2 {
        shown = lines(width, &texts(true));
    }
    shown.truncate(2);
    shown
        .into_iter()
        .map(|line| Line::from(vec![Span::styled(line, style)]))
        .collect()
}

/// Every patch of the newest series as plain text, cards open: what the column shows, for a
/// pipe or a file.
pub fn dump(thread: &AnchoredThread, width: u16) -> String {
    // What is measured is what is printed: a control character takes no room while the rows
    // are cut, and is written out as several columns afterwards.
    let thread = printable_thread(thread);
    let thread = &thread;
    let mut view = View::new(thread);
    view.fold_cards(thread, false);
    let patches = thread
        .series
        .last()
        .map_or(1, |series| series.patches.len());
    let mut out = String::new();
    for patch in 0..patches {
        view.open_patch(thread, patch);
        view.layout(thread, width, u16::MAX);
        if patch > 0 {
            out.push('\n');
        }
        for row in view.rows() {
            for line in row_lines(&view, &Sheet::default(), thread, *row, false) {
                // The screen pads a blank line after its sigil; a file needs no such tail.
                let _ = writeln!(out, "{}", line.to_string().trim_end());
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::tui::view::MIN_WIDTH;

    /// The first patch of the fixture, in a page `width` columns wide.
    fn page(thread: &AnchoredThread, width: u16) -> View {
        let mut view = View::new(thread);
        view.layout(thread, width, 24);
        view
    }

    fn texts(view: &View, thread: &AnchoredThread, row: Row, selected: bool) -> Vec<String> {
        row_lines(view, &Sheet::default(), thread, row, selected)
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    #[test]
    fn lines_break_at_spaces_and_a_long_word_is_cut() {
        assert_eq!(wrap("aaa bbb ccc", 7), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap("", 7), [""]);
        assert_eq!(wrap("one\ntwo", 7), ["one", "two"]);
        assert_eq!(wrap("a\tb", 5), ["a   ", "b"], "a tab is four cells");
    }

    #[test]
    fn an_ellipsis_marks_what_was_left_out() {
        assert_eq!(cut("abc", 5), "abc");
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(cut("中文中文", 5), "中文…", "a CJK character is two cells");
        assert_eq!(cut("abcdef", 0), "…");
    }

    #[test]
    fn dates_are_calendar_days_in_utc() {
        assert_eq!(date(Some(0)), "1970-01-01");
        assert_eq!(
            date(Some(951_782_400)),
            "2000-02-29",
            "the leap day of a century leap year"
        );
        assert_eq!(date(None), "?");
    }

    #[test]
    fn a_diff_line_shows_both_numbers_and_its_sigil() {
        let thread = fixture::thread();
        let view = page(&thread, 80);
        assert_eq!(
            texts(&view, &thread, Row::Diff(0, 0, 0), false),
            ["    120       │ -     ret = frob_enable(f);"]
        );
        assert_eq!(
            texts(&view, &thread, Row::Diff(0, 0, 5), false),
            ["          124 │ +     }"]
        );
        assert_eq!(
            texts(&view, &thread, Row::Diff(0, 0, 6), false),
            ["    121   125 │       return 0;"]
        );
    }

    #[test]
    fn the_mark_names_the_selected_row() {
        let thread = fixture::thread();
        let view = page(&thread, 80);
        let selected = texts(&view, &thread, Row::Diff(0, 0, 5), true);
        assert_eq!(selected[0], "›         124 │ +     }");
    }

    #[test]
    fn a_wide_diff_line_continues_on_the_next_line_in_a_narrow_page() {
        let thread = fixture::thread();
        let view = page(&thread, MIN_WIDTH);
        let row = Row::Diff(0, 0, 3);
        let lines = texts(&view, &thread, row, false);
        assert!(lines.len() > 1, "{lines:?}");
        assert!(lines[1].starts_with("                … "), "{:?}", lines[1]);
        let at = view
            .rows()
            .iter()
            .position(|found| *found == row)
            .expect("the line is in the column");
        assert_eq!(
            view.end_of(at) - view.start_of(at),
            lines.len() as u32,
            "the row is as high as its lines"
        );
    }

    #[test]
    fn an_open_card_says_who_how_sure_and_what() {
        let thread = fixture::thread();
        let view = page(&thread, 80);
        assert_eq!(
            texts(&view, &thread, Row::Card(0), false),
            [
                "  ╭ Rev · 1970-01-01 · high (unique quote)".to_string(),
                "  │ Needs a comment.".to_string(),
                format!("  ╰{}", "─".repeat(77)),
            ]
        );
        assert_eq!(
            texts(&view, &thread, Row::Card(1), false)[0],
            "  ╭ ↳ Rev · 1970-01-01 · high (reply to a comment)",
            "a reply to a comment says so"
        );
        assert_eq!(
            texts(&view, &thread, Row::Card(2), false)[0],
            "  ╭ Rev · 1970-01-01 · medium (several matching lines in this file)"
        );
    }

    #[test]
    fn a_comment_on_a_whole_patch_names_the_patch() {
        let thread = fixture::thread();
        let mut view = page(&thread, 80);
        view.show_patch(&thread, true);
        assert_eq!(
            texts(&view, &thread, Row::Top(3), false)[0],
            "  ╭ Rev · 1970-01-01 · low (no quoted line) · top of patch 2"
        );
    }

    #[test]
    fn a_closed_card_keeps_its_first_words() {
        let thread = fixture::thread();
        let mut view = page(&thread, 80);
        view.fold_cards(&thread, true);
        assert_eq!(
            texts(&view, &thread, Row::Card(0), false),
            ["  ▸ Rev: Needs a comment."]
        );
    }

    #[test]
    fn the_patch_header_names_the_patch_and_its_author() {
        let thread = fixture::thread();
        let view = page(&thread, 80);
        assert_eq!(
            texts(&view, &thread, Row::PatchHeader, false),
            ["  ── [PATCH 1/2] frob: check the return val…  Dev <dev@example.org> · 1970-01-01"]
        );
    }

    #[test]
    fn a_long_patch_title_is_cut_and_takes_the_room_first() {
        let mut thread = fixture::thread();
        thread.series[0].patches[0].subject =
            "check the return value of the enable call, and report what went wrong".to_string();
        let view = page(&thread, 80);
        let lines = texts(&view, &thread, Row::PatchHeader, false);
        let [wide] = &lines[..] else {
            panic!("the header is one line")
        };
        assert_eq!(width_of(wide), 80, "{wide}");
        assert!(
            wide.contains('…') && wide.ends_with("Dev <dev@example.org> · 1970-01-01"),
            "the title is cut where the author and the date still fit: {wide}"
        );

        let view = page(&thread, 40);
        let lines = texts(&view, &thread, Row::PatchHeader, false);
        let [narrow] = &lines[..] else {
            panic!("the header is one line")
        };
        assert_eq!(width_of(narrow), 40, "{narrow}");
        assert!(
            narrow.starts_with("  ── [PATCH 1/2] check the") && narrow.ends_with('…'),
            "the title alone is cut when they leave it too little: {narrow}"
        );
    }

    #[test]
    fn every_row_is_as_wide_as_the_column_and_no_wider() {
        let mut thread = fixture::thread();
        // Long in every way a row can be.
        let patch = &mut thread.series[0].patches[0];
        patch.subject = "title ".repeat(40);
        patch.author = Arc::from("author ".repeat(30));
        patch.message[0] = "word ".repeat(60);
        for file in &mut patch.files {
            file.path = format!("drivers/{}", "very/".repeat(40));
            for hunk in &mut file.hunks {
                hunk.section = Some("static void probe(void) ".repeat(20));
            }
        }
        thread.comments[0].author = Arc::from("someone ".repeat(20));
        thread.comments[0].text = "a long sentence that keeps going ".repeat(20);

        for wrapped in [false, true] {
            for width in [24, 25, 40, 79, 80, 100, 120] {
                let mut view = View::new(&thread);
                if !wrapped {
                    view.toggle_wrap(&thread);
                }
                view.layout(&thread, width, u16::MAX);
                for (index, row) in view.rows().iter().enumerate() {
                    for selected in [false, true] {
                        for line in row_lines(&view, &Sheet::default(), &thread, *row, selected) {
                            let cells = spanned_width(&line.spans);
                            // Cut short, a line of the patch or of the text is left to the
                            // terminal. So is the indentation and the first word of a line
                            // that are too wide to be told apart.
                            let text = line.spans.last().map_or("", |span| span.content.as_ref());
                            let indented =
                                text.starts_with(' ') && !text.trim_start().contains(' ');
                            let clipped = (!wrapped || indented)
                                && matches!(row, Row::Line(..) | Row::Diff(..));
                            assert!(
                                clipped || cells <= usize::from(width),
                                "width {width}, wrapped {wrapped}, row {index} {row:?}: {line}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_overview_counts_each_trailer_value_once() {
        let thread = fixture::thread();
        let view = page(&thread, 100);
        let overview = overview(&thread, &Sheet::default(), &view, 100).to_string();
        assert_eq!(overview.chars().count(), 100, "the bar fills the width");
        assert!(
            overview.starts_with(" v1 frob: check the return value  · patch 1 of 2"),
            "{overview}"
        );
        assert!(
            overview.ends_with("· Reviewed-by 1 · Signed-off-by 1"),
            "{overview}"
        );
    }

    #[test]
    fn the_status_counts_comments_by_how_sure_their_places_are() {
        let thread = fixture::thread();
        let doing = "checking the patches with b4…";
        let status = status(&thread, &Sheet::default(), vec![doing.into()], 80).to_string();
        assert_eq!(status.chars().count(), 80);
        assert!(
            status.starts_with(" loreroll · 5 comments · 2 high · 1 medium · 2 low"),
            "{status}"
        );
        assert!(status.ends_with(doing), "{status}");
    }

    #[test]
    fn a_narrow_line_under_the_page_keeps_whole_what_it_says_of_what_is_being_done() {
        let thread = fixture::thread();
        let said = "wait for b4's answer";
        let line = status(&thread, &Sheet::default(), vec![said.into()], 40).to_string();
        assert_eq!(width_of(&line), 40, "{line}");
        assert!(
            line.starts_with(" loreroll · 5") && line.ends_with(&format!(" {said}")),
            "the counts give way, and not what the program is doing: {line}"
        );

        // Cut where one of its parts ends, the counts leave no separator hanging.
        let line = status(&thread, &Sheet::default(), vec![said.into()], 55).to_string();
        assert_eq!(
            line,
            " loreroll · 5 comments · 2 high    wait for b4's answer"
        );

        // A right side as long as the line is cut itself, and is still read as far as that.
        let line = bar(
            12,
            vec![" loreroll".into()],
            vec!["series moved on".into()],
            Gives::Left,
        )
        .to_string();
        assert_eq!(line, "series move…");
    }

    #[test]
    fn a_left_side_with_no_room_for_more_than_its_name_is_left_out() {
        let said = "nothing was sent: b4 was not asked";
        let line = |width: u16| {
            bar(
                width,
                vec![" loreroll · b4/probe".into()],
                vec![said.into()],
                Gives::Left,
            )
            .to_string()
        };
        // The program, its series and a cell: kept, with the cell between the two sides.
        assert_eq!(line(55), format!(" loreroll · b4/probe {said}"));
        // A cell less, and the left side would be the program's name cut: it is left out.
        assert_eq!(line(54), format!("{said:>54}"));
        // A right side as long as the line is cut where it can still be read to.
        let line = bar(20, vec![" loreroll".into()], vec![said.into()], Gives::Left).to_string();
        assert_eq!(line, "nothing was sent: b…");
    }

    #[test]
    fn the_action_bar_says_the_keys_on_one_line_or_two_and_keeps_a_yes_a_no_a_way_out_and_the_commands()
     {
        let page = [
            ("p before sending", false),
            ("T trailers", false),
            ("? commands", true),
            ("q quit", true),
        ];
        let text = |width: usize, said: &[(&str, bool)]| {
            actions(width, said, Style::new())
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            text(52, &page),
            [" p before sending · T trailers · ? commands · q quit"]
        );
        // One cell less: what is said last goes on a second line.
        assert_eq!(
            text(51, &page),
            [" p before sending · T trailers · ? commands", " q quit"]
        );

        // Where two lines do not hold everything, only what is kept is said.
        let asking = [
            ("y continue", true),
            ("Tab change target", false),
            ("c copy command", false),
            ("Esc cancel", true),
            ("? commands", true),
        ];
        assert_eq!(
            text(30, &asking),
            [" y continue · Esc cancel", " ? commands"]
        );
        // Where even that is more than two lines say, two lines are said and no more.
        assert_eq!(text(10, &asking).len(), 2);
        // A mode that says nothing of its keys has a line that says nothing.
        assert_eq!(text(60, &[]), [" "]);
    }

    #[test]
    fn a_text_shown_in_the_middle_of_a_page_is_one_block() {
        let shown: Vec<String> = block("one two three four\n\nfive six", 13)
            .iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            shown,
            [
                "one two three",
                "four         ",
                "             ",
                "five six     "
            ]
        );
    }

    #[test]
    fn what_is_written_out_carries_no_terminal_commands() {
        assert_eq!(
            printable("a\tb\nc\u{7f}\u{1b}]0;x\u{7}"),
            "a\tb\nc\\u{7f}\\u{1b}]0;x\\u{7}"
        );
        let mut thread = fixture::thread();
        thread.comments[0].text = "\u{1b}]0;owned\u{7} here".to_string();
        let shown = dump(&thread, 100);
        assert!(shown.contains("\\u{1b}]0;owned\\u{7} here"), "{shown:?}");
        assert!(!shown.contains('\u{1b}'), "{shown:?}");

        // They are written out before anything is measured, so a row stays as wide as it
        // was cut to be.
        thread.series[0].patches[0].subject = "a\u{1b}".repeat(60);
        thread.series[0].patches[0].author = Arc::from("x\u{7}".repeat(20));
        thread.comments[0].text = "b\u{1f}".repeat(60);
        let shown = dump(&thread, 100);
        let widest = shown.lines().map(width_of).max();
        assert_eq!(widest, Some(100), "{shown:?}");
    }

    #[test]
    fn plain_text_shows_every_patch_with_every_card_open() {
        let thread = fixture::thread();
        let text = dump(&thread, 100);
        for expected in [
            "── [PATCH 1/2] frob: check the return value",
            "── [PATCH 2/2] frob: tell the user",
            "│ Needs a comment.",
            "│ Agreed, fixed in v2.",
            "│ Which return is this?",
            "│ Looks good, one thing below.",
            "│ Nice series.",
            "+         dev_err(dev, \"cannot enable\\n\");",
            "+     int ret;",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn a_series_on_a_branch_shows_its_ticks_and_what_cannot_stand_where_it_was_sent() {
        let thread = fixture::thread();
        let mut view = page(&thread, 100);
        let said = thread.comments.len();
        let sheet = Sheet {
            branch: Some(String::from("b4/probe")),
            review_of: Some(2),
            ticked: vec![true; said],
            outdated: vec![Some(Outdated::LineGone); said],
        };
        let overview = overview(&thread, &sheet, &view, 100).to_string();
        assert!(
            overview.contains(" b4/probe v") && overview.contains(" · review of v2"),
            "{overview}"
        );
        let status = status(&thread, &sheet, vec!["? for keys".into()], 80).to_string();
        assert!(
            status.contains(&format!(
                " loreroll · {said} comments · {said} ticked · {said} outdated "
            )),
            "{status}"
        );

        // Every card starts with a ticked box, open or folded, and says why it is not where
        // it was sent. The one on the series as a whole never folds.
        let mut open = 0;
        for row in view.rows() {
            if row.comment().is_some() {
                let head = row_lines(&view, &sheet, &thread, *row, false)
                    .remove(0)
                    .to_string();
                assert!(head.contains("[x] "), "{head}");
                assert!(head.contains("the line it was on is gone"), "{head}");
                open += 1;
            }
        }
        assert!(open > 0, "the thread has comments");
        view.fold_cards(&thread, true);
        view.layout(&thread, 100, u16::MAX);
        let mut folded = 0;
        for row in view.rows() {
            if row.comment().is_some() {
                let head = row_lines(&view, &sheet, &thread, *row, false)
                    .remove(0)
                    .to_string();
                folded += usize::from(head.starts_with("  ▸ "));
            }
        }
        assert!(folded > 0, "the cards fold, box and all");
    }

    #[test]
    fn the_top_line_of_a_page_without_a_column_names_the_series() {
        let line = heading("b4/probe", 3, "probe: a series", 60).to_string();
        assert!(line.starts_with(" b4/probe v3 probe: a series"), "{line}");
        assert_eq!(line.chars().count(), 60, "the bar fills the width");
    }
}
