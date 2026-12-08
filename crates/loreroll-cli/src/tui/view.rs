//! The single column: the rows it is made of and the one that is selected.

use std::collections::HashMap;

use loreroll_core::model::{
    AnchorTarget, AnchoredThread, DiffLineId, MessageSection, MsgId, PatchSnapshot,
};

use super::render::wrap;

/// Narrowest column text is wrapped for. A narrower page shows lines cut short instead.
pub const MIN_WIDTH: u16 = 24;
/// Columns before the text of a diff line: the mark, the two line numbers, the rule and
/// the sigil.
pub const DIFF_TEXT: usize = 18;
/// Columns before the text of a line of prose.
pub const PROSE_TEXT: usize = 4;
/// Columns before the text of a comment: the mark and its rule.
pub const CARD_TEXT: usize = 4;

/// One selectable line of the column. An open card fills several screen lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// A comment that belongs to no line, in the list above the patch.
    Top(usize),
    PatchHeader,
    /// Where the commit message, or the notes below it, begins.
    Prose(MessageSection),
    Line(MessageSection, u32),
    File(usize),
    Hunk(usize, usize),
    Diff(usize, usize, usize),
    /// A comment under the line, or at the end of the file, it is about.
    Card(usize),
}

impl Row {
    /// The comment the row shows, if it is a card.
    pub fn comment(self) -> Option<usize> {
        match self {
            Row::Top(index) | Row::Card(index) => Some(index),
            _ => None,
        }
    }
}

/// What a card hangs from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    Top,
    Line(MessageSection, u32),
    Diff(DiffLineId),
    Hunk(usize, usize),
    File(usize),
}

/// Where the reader stands, in terms that outlive the rows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Focus {
    Comment(MsgId),
    Row(Row),
}

/// The column as shown for one patch of one series.
pub struct View {
    series: usize,
    patch: usize,
    /// Whether the comments that belong to no line are listed above the patch.
    top_comments: bool,
    /// Whether long lines continue on the next screen line instead of being cut.
    wrap: bool,
    /// Per comment of the thread: whether its card is closed.
    folded: Vec<bool>,
    rows: Vec<Row>,
    cursor: usize,
    /// First screen line of the page.
    top: u32,
    /// Screen line each row starts at, in a page of `width` by `page`.
    starts: Vec<u32>,
    total: u32,
    width: u16,
    page: u16,
}

impl View {
    /// The newest series, at its first patch.
    pub fn new(thread: &AnchoredThread) -> Self {
        let mut view = Self {
            series: thread.series.len().saturating_sub(1),
            patch: 0,
            top_comments: true,
            wrap: true,
            folded: vec![false; thread.comments.len()],
            rows: Vec::new(),
            cursor: 0,
            top: 0,
            starts: Vec::new(),
            total: 0,
            width: MIN_WIDTH,
            page: 1,
        };
        view.open(thread);
        view
    }

    pub fn series(&self) -> usize {
        self.series
    }

    pub fn patch(&self) -> usize {
        self.patch
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Screen line each row starts at.
    pub fn starts(&self) -> &[u32] {
        &self.starts
    }

    /// Width the column was last fitted to.
    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// First screen line of the page.
    pub fn top(&self) -> u32 {
        self.top
    }

    /// Screen line a row starts at.
    pub fn start_of(&self, row: usize) -> u32 {
        self.starts.get(row).copied().unwrap_or(0)
    }

    /// Screen line after a row.
    pub fn end_of(&self, row: usize) -> u32 {
        self.starts.get(row + 1).copied().unwrap_or(self.total)
    }

    pub fn shows_top_comments(&self) -> bool {
        self.top_comments
    }

    pub fn wraps(&self) -> bool {
        self.wrap
    }

    pub fn is_folded(&self, comment: usize) -> bool {
        self.folded[comment]
    }

    /// Fits the column to a page of `width` by `page` screen lines.
    pub fn layout(&mut self, thread: &AnchoredThread, width: u16, page: u16) {
        let width = width.max(MIN_WIDTH);
        if width != self.width || page != self.page {
            self.width = width;
            self.page = page;
            self.relayout(thread);
        }
    }

    pub fn move_by(&mut self, rows: i64) {
        let Some(last) = self.rows.len().checked_sub(1) else {
            return;
        };
        self.cursor = (self.cursor as i64 + rows).clamp(0, last as i64) as usize;
        self.keep_selected_in_page();
    }

    pub fn jump(&mut self, to_end: bool) {
        if self.rows.is_empty() {
            return;
        }
        self.cursor = if to_end { self.rows.len() - 1 } else { 0 };
        self.top = if to_end {
            self.total.saturating_sub(u32::from(self.page))
        } else {
            0
        };
    }

    /// Moves the selection by about one page, as far as the column goes.
    pub fn page(&mut self, down: bool) {
        if self.rows.is_empty() {
            return;
        }
        let want = u32::from(self.page.max(1));
        let here = self.starts[self.cursor];
        if down {
            self.cursor = self
                .starts
                .iter()
                .position(|&start| start >= here + want)
                .unwrap_or(self.rows.len() - 1);
        } else {
            let limit = here.saturating_sub(want);
            self.cursor = (1..=self.cursor)
                .rev()
                .find(|&row| self.starts[row] <= limit)
                .map_or(0, |row| row - 1);
        }
        self.keep_selected_in_page();
    }

    /// Steps to the next card, the list at the top included.
    pub fn next_comment(&mut self) {
        if let Some(row) =
            (self.cursor + 1..self.rows.len()).find(|&row| self.rows[row].comment().is_some())
        {
            self.cursor = row;
            self.keep_selected_in_page();
        }
    }

    /// Steps back to the previous card, the list at the top included.
    pub fn previous_comment(&mut self) {
        if let Some(row) = (0..self.cursor)
            .rev()
            .find(|&row| self.rows[row].comment().is_some())
        {
            self.cursor = row;
            self.keep_selected_in_page();
        }
    }

    /// Opens or closes the card under the selection, or every card hanging from the
    /// selected line.
    pub fn toggle_card(&mut self, thread: &AnchoredThread) {
        let mut row = self.cursor;
        let cards = match self.rows.get(row).and_then(|row| row.comment()) {
            Some(comment) => vec![comment],
            None => {
                let mut cards = Vec::new();
                while let Some(Row::Card(comment)) = self.rows.get(row + 1) {
                    cards.push(*comment);
                    row += 1;
                }
                cards
            }
        };
        if cards.is_empty() {
            return;
        }
        for comment in cards {
            self.folded[comment] = !self.folded[comment];
        }
        self.relayout(thread);
    }

    /// Opens or closes every card in the column.
    pub fn fold_cards(&mut self, thread: &AnchoredThread, folded: bool) {
        for comment in self.rows.iter().filter_map(|row| row.comment()) {
            self.folded[comment] = folded;
        }
        self.relayout(thread);
    }

    pub fn toggle_top_comments(&mut self, thread: &AnchoredThread) {
        let focus = self.focus(thread);
        let offset = self.offset_of_selected();
        self.top_comments = !self.top_comments;
        self.rebuild(thread);
        self.return_to(thread, focus, offset);
    }

    pub fn toggle_wrap(&mut self, thread: &AnchoredThread) {
        self.wrap = !self.wrap;
        self.relayout(thread);
    }

    pub fn show_patch(&mut self, thread: &AnchoredThread, forward: bool) {
        let Some(series) = thread.series.get(self.series) else {
            return;
        };
        let count = series.patches.len();
        if count < 2 {
            return;
        }
        self.patch = (self.patch + if forward { 1 } else { count - 1 }) % count;
        self.open(thread);
    }

    pub fn show_series(&mut self, thread: &AnchoredThread, forward: bool) {
        let count = thread.series.len();
        if count < 2 {
            return;
        }
        self.series = (self.series + if forward { 1 } else { count - 1 }) % count;
        self.patch = 0;
        self.open(thread);
    }

    /// Shows the patch at `index` of the current series, from its first row.
    pub fn open_patch(&mut self, thread: &AnchoredThread, index: usize) {
        self.patch = index;
        self.open(thread);
    }

    /// Moves to another snapshot of the same thread, as after a refresh, and keeps the
    /// reader's place: same series version, same patch number, same comment or line.
    pub fn rebind(&mut self, was: &AnchoredThread, now: &AnchoredThread) {
        let focus = self.focus(was);
        let offset = self.offset_of_selected();
        let series = was.series.get(self.series);
        let patch_no = series
            .and_then(|series| series.patches.get(self.patch))
            .map(|patch| patch.patch_no);
        let version = series.map(|series| series.version);
        let folded = std::mem::take(&mut self.folded);
        self.folded = now
            .comments
            .iter()
            .map(|comment| {
                was.comments.iter().zip(&folded).any(|(before, folded)| {
                    *folded && before.msgid == comment.msgid && before.anchor == comment.anchor
                })
            })
            .collect();
        if let Some(version) = version {
            self.series = now
                .series
                .iter()
                .rposition(|series| series.version == version)
                .unwrap_or(self.series);
        }
        if let Some(patch_no) = patch_no {
            self.patch = now
                .series
                .get(self.series)
                .and_then(|series| {
                    series
                        .patches
                        .iter()
                        .rposition(|patch| patch.patch_no == patch_no)
                })
                .unwrap_or(0);
        }
        self.rebuild(now);
        self.top = 0;
        self.return_to(now, focus, offset);
    }

    /// The current patch from its first row.
    fn open(&mut self, thread: &AnchoredThread) {
        self.cursor = 0;
        self.rebuild(thread);
        self.top = 0;
    }

    fn rebuild(&mut self, thread: &AnchoredThread) {
        self.series = self.series.min(thread.series.len().saturating_sub(1));
        self.patch = self.patch.min(self.last_patch(thread));
        self.rows = rows(thread, self.series, self.patch, self.top_comments);
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
        self.relayout(thread);
    }

    /// Index of the last patch of the current series.
    fn last_patch(&self, thread: &AnchoredThread) -> usize {
        thread
            .series
            .get(self.series)
            .map_or(0, |series| series.patches.len().saturating_sub(1))
    }

    fn relayout(&mut self, thread: &AnchoredThread) {
        let patch = thread
            .series
            .get(self.series)
            .and_then(|series| series.patches.get(self.patch));
        let mut start = 0;
        self.starts = self
            .rows
            .iter()
            .map(|row| {
                let at = start;
                start += self.height(thread, patch, *row);
                at
            })
            .collect();
        self.total = start;
        self.keep_selected_in_page();
    }

    /// Screen lines the row fills in the current page.
    fn height(&self, thread: &AnchoredThread, patch: Option<&PatchSnapshot>, row: Row) -> u32 {
        let width = usize::from(self.width);
        let lines = |text: &str, lead: usize| wrap(text, width - lead).len() as u32;
        let file = |index: usize| patch.and_then(|patch| patch.files.get(index));
        match row {
            Row::Top(index) | Row::Card(index) if self.folded[index] => 1,
            Row::Top(index) | Row::Card(index) => {
                2 + lines(&thread.comments[index].text, CARD_TEXT)
            }
            Row::Line(section, line_no) if self.wrap => {
                let prose = match section {
                    MessageSection::Message => patch.map(|patch| &patch.message),
                    MessageSection::Notes => patch.map(|patch| &patch.notes),
                };
                prose
                    .and_then(|prose| prose.get(line_no as usize))
                    .map_or(1, |text| lines(text, PROSE_TEXT))
            }
            Row::Diff(index, hunk, line) if self.wrap => file(index)
                .and_then(|file| file.hunks.get(hunk))
                .and_then(|hunk| hunk.lines.get(line))
                .map_or(1, |line| lines(&line.text, DIFF_TEXT)),
            _ => 1,
        }
    }

    fn keep_selected_in_page(&mut self) {
        if self.rows.is_empty() {
            self.top = 0;
            return;
        }
        let page = u32::from(self.page);
        let start = self.starts[self.cursor];
        let end = self.end_of(self.cursor);
        if start < self.top || end > self.top + page {
            self.top = if end - start > page {
                end - page
            } else if start < self.top {
                start
            } else {
                end - page
            };
        }
        self.top = self.top.min(self.total.saturating_sub(page));
    }

    /// Distance between the top of the page and the top of the selected row.
    fn offset_of_selected(&self) -> u32 {
        self.start_of(self.cursor).saturating_sub(self.top)
    }

    fn focus(&self, thread: &AnchoredThread) -> Option<Focus> {
        let row = *self.rows.get(self.cursor)?;
        Some(match row.comment() {
            Some(comment) => Focus::Comment(thread.comments[comment].msgid.clone()),
            None => Focus::Row(row),
        })
    }

    fn return_to(&mut self, thread: &AnchoredThread, focus: Option<Focus>, offset: u32) {
        let found = match focus {
            Some(Focus::Comment(msgid)) => {
                self.rows.iter().enumerate().find_map(|(row, candidate)| {
                    candidate
                        .comment()
                        .filter(|comment| thread.comments[*comment].msgid == msgid)
                        .map(|_| row)
                })
            }
            Some(Focus::Row(wanted)) => self.rows.iter().position(|row| *row == wanted),
            None => None,
        };
        if let Some(row) = found {
            self.cursor = row;
            self.top = self.start_of(row).saturating_sub(offset);
        }
        self.keep_selected_in_page();
    }
}

/// The rows of one patch, with every card right under what it is about.
fn rows(thread: &AnchoredThread, series: usize, patch: usize, top_comments: bool) -> Vec<Row> {
    let Some(snapshot) = thread
        .series
        .get(series)
        .and_then(|series| series.patches.get(patch))
    else {
        // A thread without a patch series has nothing to show but its comments.
        return if top_comments {
            top_cards(thread)
        } else {
            Vec::new()
        };
    };
    let series_no = series as u16;
    let patch_no = snapshot.patch_no;
    let here = |series: &u16, patch: &u16| *series == series_no && *patch == patch_no;
    let file = |path: &String| snapshot.files.iter().position(|file| file.path == *path);
    let mut hanging: HashMap<Place, Vec<usize>> = HashMap::new();
    for (index, comment) in thread.comments.iter().enumerate() {
        let place = match comment.anchor.target() {
            AnchorTarget::Series { .. } => Place::Top,
            AnchorTarget::Patch { series, patch_no } if here(series, patch_no) => Place::Top,
            AnchorTarget::Line {
                series,
                patch_no,
                line,
                ..
            } if here(series, patch_no) => Place::Diff(*line),
            AnchorTarget::CommitMessageLine {
                series,
                patch_no,
                section,
                line_no,
            } if here(series, patch_no) => Place::Line(*section, *line_no),
            AnchorTarget::Hunk {
                series,
                patch_no,
                path,
                hunk,
            } if here(series, patch_no) => match file(path) {
                Some(file) if (*hunk as usize) < snapshot.files[file].hunks.len() => {
                    Place::Hunk(file, *hunk as usize)
                }
                Some(file) => Place::File(file),
                None => continue,
            },
            AnchorTarget::File {
                series,
                patch_no,
                path,
            } if here(series, patch_no) => match file(path) {
                Some(file) => Place::File(file),
                None => continue,
            },
            _ => continue,
        };
        hanging.entry(place).or_default().push(index);
    }
    let mut rows = Vec::new();
    if top_comments {
        rows.extend(
            hanging
                .remove(&Place::Top)
                .into_iter()
                .flatten()
                .map(Row::Top),
        );
    }
    let mut cards = |place: Place, rows: &mut Vec<Row>| {
        rows.extend(hanging.remove(&place).into_iter().flatten().map(Row::Card));
    };
    rows.push(Row::PatchHeader);
    for (section, lines) in [
        (MessageSection::Message, &snapshot.message),
        (MessageSection::Notes, &snapshot.notes),
    ] {
        if lines.is_empty() {
            continue;
        }
        rows.push(Row::Prose(section));
        for line_no in 0..lines.len() {
            let line_no = line_no as u32;
            rows.push(Row::Line(section, line_no));
            cards(Place::Line(section, line_no), &mut rows);
        }
    }
    let mut open: Option<usize> = None;
    for (file, diff) in snapshot.files.iter().enumerate() {
        // A card about the whole file stands at the end of that file.
        if let Some(closed) = open.replace(file) {
            cards(Place::File(closed), &mut rows);
        }
        rows.push(Row::File(file));
        for (hunk, lines) in diff.hunks.iter().enumerate() {
            rows.push(Row::Hunk(file, hunk));
            for (line, diff_line) in lines.lines.iter().enumerate() {
                rows.push(Row::Diff(file, hunk, line));
                cards(Place::Diff(diff_line.id), &mut rows);
            }
            // A card about a single hunk stands at the end of that hunk.
            cards(Place::Hunk(file, hunk), &mut rows);
        }
    }
    if let Some(last) = open {
        cards(Place::File(last), &mut rows);
    }
    rows
}

/// The comments of a thread that holds no patch series.
fn top_cards(thread: &AnchoredThread) -> Vec<Row> {
    thread
        .comments
        .iter()
        .enumerate()
        .filter(|(_, comment)| matches!(comment.anchor.target(), AnchorTarget::Series { .. }))
        .map(|(index, _)| Row::Top(index))
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fixture;

    /// The first patch in a page ten lines high.
    fn shown(thread: &AnchoredThread, width: u16) -> View {
        let mut view = View::new(thread);
        view.layout(thread, width, 10);
        view
    }

    fn row_of(view: &View, row: Row) -> usize {
        view.rows()
            .iter()
            .position(|found| *found == row)
            .expect("the row is in the column")
    }

    fn height_of(view: &View, row: usize) -> u32 {
        view.end_of(row) - view.start_of(row)
    }

    #[test]
    fn every_card_stands_under_what_it_is_about() {
        let thread = fixture::thread();
        let view = shown(&thread, 80);
        let rows = view.rows();
        assert_eq!(
            rows[0],
            Row::Top(4),
            "the comment on the series is listed first"
        );
        let line = row_of(&view, Row::Diff(0, 0, 4));
        assert_eq!(
            &rows[line + 1..line + 3],
            &[Row::Card(0), Row::Card(1)],
            "the comment on the return line and the reply to it follow that line"
        );
        let end = row_of(&view, Row::Diff(0, 1, 4));
        assert_eq!(
            rows[end + 1],
            Row::Card(2),
            "a comment on a line that occurs twice stands at the end of the file"
        );
        assert!(
            !rows.contains(&Row::Top(3)),
            "the comment top-posted to the second patch is not in this one"
        );
    }

    #[test]
    fn the_next_patch_comes_with_its_own_comments() {
        let thread = fixture::thread();
        let mut view = shown(&thread, 80);
        view.show_patch(&thread, true);
        assert_eq!(view.patch(), 1);
        assert_eq!(
            &view.rows()[..2],
            &[Row::Top(3), Row::Top(4)],
            "the comment top-posted to this patch, then the one on the series"
        );
        assert_eq!(view.cursor(), 0, "the patch is shown from its first row");
        assert!(
            view.rows()[2..].iter().all(|row| row.comment().is_none()),
            "the second patch has no comment on a line"
        );
        view.show_patch(&thread, true);
        assert_eq!(view.patch(), 0, "after the last patch comes the first");
    }

    #[test]
    fn top_comments_are_hidden_and_shown_without_losing_the_place() {
        let thread = fixture::thread();
        let mut view = shown(&thread, 80);
        let line = row_of(&view, Row::Diff(0, 0, 5));
        view.move_by(line as i64);
        view.toggle_top_comments(&thread);
        assert!(!view.shows_top_comments());
        assert_eq!(view.rows()[view.cursor()], Row::Diff(0, 0, 5));
        assert!(
            view.rows()[..line]
                .iter()
                .all(|row| !matches!(row, Row::Top(_)))
        );
        view.toggle_top_comments(&thread);
        assert_eq!(view.rows()[view.cursor()], Row::Diff(0, 0, 5));
        assert_eq!(view.rows()[0], Row::Top(4));
    }

    #[test]
    fn comments_are_visited_in_order_and_the_last_one_is_a_stop() {
        let thread = fixture::thread();
        let mut view = shown(&thread, 80);
        assert_eq!(view.rows()[view.cursor()], Row::Top(4));
        view.next_comment();
        assert_eq!(view.rows()[view.cursor()], Row::Card(0));
        view.next_comment();
        assert_eq!(view.rows()[view.cursor()], Row::Card(1));
        view.next_comment();
        assert_eq!(view.rows()[view.cursor()], Row::Card(2));
        view.next_comment();
        assert_eq!(
            view.rows()[view.cursor()],
            Row::Card(2),
            "nothing follows the last comment"
        );
        view.previous_comment();
        assert_eq!(view.rows()[view.cursor()], Row::Card(1));
    }

    #[test]
    fn a_closed_card_is_one_line() {
        let thread = fixture::thread();
        let mut view = shown(&thread, 80);
        view.next_comment();
        let card = view.cursor();
        assert_eq!(height_of(&view, card), 3, "head, text, foot");
        view.toggle_card(&thread);
        assert!(view.is_folded(0));
        assert_eq!(height_of(&view, card), 1);
        view.fold_cards(&thread, false);
        assert!(!view.is_folded(0));
        assert_eq!(height_of(&view, card), 3);
    }

    #[test]
    fn the_selected_row_stays_in_the_page() {
        let thread = fixture::thread();
        let mut view = View::new(&thread);
        view.layout(&thread, 80, 5);
        for _ in 0..60 {
            view.move_by(1);
            let (top, start, end) = (
                view.top(),
                view.start_of(view.cursor()),
                view.end_of(view.cursor()),
            );
            assert!(
                start >= top && end <= top + 5,
                "row {} at {start}..{end} in a page from {top}",
                view.cursor()
            );
        }
        view.jump(false);
        assert_eq!((view.cursor(), view.top()), (0, 0));
        view.jump(true);
        assert_eq!(view.cursor(), view.rows().len() - 1);
        assert_eq!(view.top(), view.end_of(view.rows().len() - 1) - 5);
    }

    #[test]
    fn a_new_snapshot_of_the_thread_keeps_the_place_of_the_reader() {
        let thread = fixture::thread();
        let mut view = shown(&thread, 80);
        view.next_comment();
        view.toggle_card(&thread);
        view.next_comment();
        view.rebind(&thread, &thread.clone());
        assert_eq!(view.rows()[view.cursor()], Row::Card(1));
        assert!(view.is_folded(0), "a card closed before is closed after");
        assert!(!view.is_folded(1));
    }

    #[test]
    fn long_lines_wrap_unless_cutting_is_chosen() {
        let thread = fixture::thread();
        let mut view = shown(&thread, MIN_WIDTH);
        let line = row_of(&view, Row::Line(MessageSection::Message, 0));
        let expected = wrap("Check what frob_enable() returns.", 20).len() as u32;
        assert!(expected > 1);
        assert_eq!(height_of(&view, line), expected);
        view.toggle_wrap(&thread);
        assert_eq!(height_of(&view, line), 1);
    }

    #[test]
    fn paging_moves_by_a_page_at_a_time() {
        let thread = fixture::thread();
        let mut view = View::new(&thread);
        view.layout(&thread, 80, 5);
        view.page(true);
        assert_eq!(
            view.start_of(view.cursor()),
            5,
            "the row a page below the top"
        );
        view.page(false);
        assert_eq!(view.cursor(), 0);
    }

    #[test]
    fn a_thread_without_a_patch_series_lists_its_comments() {
        let thread = fixture::discussion();
        assert!(thread.series.is_empty());
        let mut view = shown(&thread, 80);
        assert_eq!(view.rows(), [Row::Top(0), Row::Top(1)]);
        view.toggle_top_comments(&thread);
        assert!(view.rows().is_empty());
        view.next_comment();
        view.show_patch(&thread, true);
        view.show_series(&thread, true);
        view.page(true);
        assert_eq!((view.cursor(), view.top()), (0, 0));
    }

    #[test]
    fn a_hunk_card_stands_at_the_end_of_its_hunk_before_the_next_hunk() {
        let mut thread = fixture::thread();
        thread.comments[0].anchor =
            loreroll_core::model::Anchor::quoted_hunk(0, 1, "drivers/frob.c", 0);
        let view = shown(&thread, 80);
        let rows = view.rows();
        let second_hunk = row_of(&view, Row::Hunk(0, 1));
        assert_eq!(
            rows[second_hunk - 1],
            Row::Card(0),
            "a hunk-level card sits at the end of hunk 0, right before hunk 1"
        );
    }
}
