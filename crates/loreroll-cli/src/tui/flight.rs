//! What is done about a series before it is sent, over the page: what the checker said of each
//! patch, and how a finding is fixed by hand in the editor; whom the cover letter goes to; and
//! what would go out — shown, and sent only where the person says so twice.

use loreroll_core::checks::{Checks, Finding};
use loreroll_core::cover::{self, Recipient};
use loreroll_core::git::Git;
use loreroll_core::local::Series;
use loreroll_core::model::ActionStep;
use loreroll_core::send::{Outgoing, Sign, Standing, Whom};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};

use super::{Input, centered, render};
use crate::report;

/// What is looked at of a series before it is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    /// What the checker said of each patch.
    Checks,
    /// Whom the cover letter goes to.
    Cover,
    /// The messages as b4 would send them.
    Send,
}

impl Tab {
    /// The tabs, in the order the keys walk them.
    const ALL: [Self; 3] = [Self::Checks, Self::Cover, Self::Send];

    /// The tab after this one, or the one before it: a walk round.
    fn step(self, forward: bool) -> Self {
        let at = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        let of = Self::ALL.len();
        Self::ALL[(at + if forward { 1 } else { of - 1 }) % of]
    }

    /// The tab's place among them, as counted.
    fn counted(self) -> usize {
        Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0) + 1
    }

    pub(super) fn named(self) -> &'static str {
        match self {
            Self::Checks => "the checker's findings",
            Self::Cover => "the cover letter",
            Self::Send => "what would go out",
        }
    }
}

/// What b4 wrote instead of sending: every message of the series as it would go out.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Written {
    /// In the order they go out.
    pub messages: Vec<Whole>,
}

/// One message of the series as b4 wrote it to be looked over.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Whole {
    /// What it is about and whom it goes to.
    pub of: Outgoing,
    /// The message, headers and all.
    pub text: String,
}

/// What asks, over the tab, whether what would go out goes out, and to whom.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Confirm {
    /// What is under the mark: the person alone, unless they move it.
    pub whom: Whom,
    /// The step that sends to the person alone, as it would run.
    pub to_myself: ActionStep,
    /// The step that sends to everyone the series is addressed to, as it would run.
    pub to_everyone: ActionStep,
    /// `y` was said once already: the next `y` sends.
    pub again: bool,
}

/// What the page shows of one series before it is sent.
#[derive(Debug)]
pub(super) struct Flight {
    /// Of the series on this branch.
    pub branch: String,
    version: u32,
    /// How many patches the series has: said where it is asked whether anything goes out.
    patches: usize,
    tab: Tab,
    /// What the checker said of the patches, or why it could not: `None` until b4 answered.
    checks: Option<Result<Checks, String>>,
    /// Whom the cover letter names, and whether each of them stays.
    recipients: Vec<Recipient>,
    kept: Vec<bool>,
    /// What b4 says the letter wants before the series is sent.
    wants: Vec<&'static str>,
    /// What b4 said of collecting into the letter, when it was asked to.
    collected: Option<String>,
    /// What b4 wrote instead of sending, or why it refused: `None` until b4 answered, and
    /// once the series stands otherwise than it did then.
    written: Option<Result<Written, String>>,
    /// Where the series stood while b4 was asked: what was written out stands for that alone.
    written_for: Option<Standing>,
    /// b4 is being asked to write them out.
    writing: bool,
    /// Whether b4 signs the messages.
    sign: Sign,
    /// The message whose text is shown as b4 wrote it, when one is.
    opened: Option<usize>,
    /// The box over the tab that asks whether, and to whom.
    pub confirm: Option<Confirm>,
    /// The row under the mark, among those the mark can stand on.
    mark: usize,
    /// How far the tab is scrolled.
    top: u16,
    /// What was last done, or why nothing was, until something else is.
    pub remark: Option<String>,
}

impl Flight {
    /// The page of the series before anything was asked of b4, on the checker's findings.
    pub fn of(series: &Series) -> Self {
        let mut flight = Self {
            branch: series.branch.clone(),
            version: 0,
            patches: 0,
            tab: Tab::Checks,
            checks: None,
            recipients: Vec::new(),
            kept: Vec::new(),
            wants: Vec::new(),
            collected: None,
            written: None,
            written_for: None,
            writing: false,
            sign: Sign::AsConfigured,
            opened: None,
            confirm: None,
            mark: 0,
            top: 0,
            remark: None,
        };
        flight.adopt(series);
        flight
    }

    /// Takes what the series is now: whom its letter names, and what b4 says it wants. What
    /// was marked stays so by who was marked: one the letter names anew is kept.
    pub fn adopt(&mut self, series: &Series) {
        self.version = series.cover.tracking.series.revision;
        self.patches = series.patches.len();
        let before = std::mem::take(&mut self.recipients);
        self.recipients = cover::recipients(series);
        let marked = self.kept.clone();
        self.kept = self
            .recipients
            .iter()
            .map(|recipient| {
                before
                    .iter()
                    .position(|old| old == recipient)
                    .is_none_or(|at| marked[at])
            })
            .collect();
        self.wants = series
            .said
            .as_ref()
            .map(report::letter_wants)
            .unwrap_or_default();
    }

    /// The tab after the one shown, or the one before it. `true` when the tab shown is now
    /// what would go out and nothing was written out for it: b4 is to be asked.
    pub fn step_tab(&mut self, forward: bool) -> bool {
        self.tab = self.tab.step(forward);
        self.opened = None;
        self.mark = 0;
        self.top = 0;
        self.tab == Tab::Send && !self.writing && self.written.is_none()
    }

    /// The next row the mark can stand on, or the one before it.
    pub fn step_mark(&mut self, by: i32) {
        let count = self.marks() as i32;
        if count > 0 {
            self.mark = (self.mark as i32 + by).clamp(0, count - 1) as usize;
        }
    }

    pub fn scroll(&mut self, by: i16) {
        self.top = self.top.saturating_add_signed(by);
    }

    /// How many rows the mark can stand on.
    fn marks(&self) -> usize {
        match self.tab {
            Tab::Checks => self.findings().count(),
            Tab::Cover => self.recipients.len(),
            Tab::Send if self.opened.is_some() => 0,
            Tab::Send => self
                .written
                .as_ref()
                .and_then(|written| written.as_ref().ok())
                .map_or(0, |written| written.messages.len()),
        }
    }

    /// Every finding, with the patch it is about and its place among that patch's findings.
    fn findings(&self) -> impl Iterator<Item = (usize, usize)> {
        let patches = self
            .checks
            .as_ref()
            .and_then(|checks| checks.as_ref().ok())
            .map(|checks| checks.patches.as_slice())
            .unwrap_or(&[]);
        patches.iter().enumerate().flat_map(|(patch, checked)| {
            checked
                .findings
                .iter()
                .enumerate()
                .map(move |(at, _)| (patch, at))
        })
    }

    /// The finding under the mark, with the patch it is about.
    pub fn finding(&self) -> Option<(usize, &Finding)> {
        let checks = self.checks.as_ref()?.as_ref().ok()?;
        let (patch, at) = self.findings().nth(self.mark)?;
        Some((patch, &checks.patches[patch].findings[at]))
    }

    /// Keeps the recipient under the mark in the letter, or drops them from it.
    pub fn toggle_kept(&mut self) {
        if let Some(kept) = self.kept.get_mut(self.mark) {
            *kept = !*kept;
        }
    }

    /// Whether the recipient under the mark stays in the letter; `None` when the mark is on
    /// none.
    pub fn recipient_under_the_mark(&self) -> Option<bool> {
        self.kept.get(self.mark).copied()
    }

    /// Whom of the letter's recipients stays in it, by place.
    pub fn kept(&self) -> &[bool] {
        &self.kept
    }

    /// Shows the message under the mark as b4 wrote it, or leaves it.
    pub fn open_message(&mut self) {
        self.opened = match self.opened {
            Some(_) => None,
            None => (self.mark < self.marks()).then_some(self.mark),
        };
        self.top = 0;
    }

    fn message(&self, at: usize) -> Option<&Whole> {
        self.written.as_ref()?.as_ref().ok()?.messages.get(at)
    }

    /// Whether the message under the mark is there to be shown as b4 wrote it; `Err` says
    /// what b4 is at, or why there is none.
    pub fn message_openable(&self) -> Result<(), String> {
        if self.message(self.mark).is_some() {
            return Ok(());
        }
        Err(
            match self
                .written
                .as_ref()
                .map(|written| written.as_ref().map_err(String::as_str))
            {
                Some(Err(why)) => format!(
                    "b4 wrote nothing: {}",
                    why.lines().next().unwrap_or_default()
                ),
                Some(Ok(_)) => String::from("b4 wrote no message"),
                None if self.writing => String::from("b4 is writing the messages out"),
                None => String::from("the messages are not written out: r has b4 write them"),
            },
        )
    }

    /// Has b4 not sign, or sign as configured again. What was written out stood for the one
    /// before, and is asked for again.
    pub fn toggle_sign(&mut self) -> Sign {
        self.sign = match self.sign {
            Sign::AsConfigured => Sign::Not,
            Sign::Not => Sign::AsConfigured,
        };
        self.stale();
        self.sign
    }

    pub fn sign(&self) -> Sign {
        self.sign
    }

    /// The tab shown.
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// How far the box is scrolled: for the tests, which cannot see into the box.
    #[cfg(test)]
    pub fn scrolled(&self) -> u16 {
        self.top
    }

    /// Whether the messages b4 wrote out are there to be looked over.
    pub fn is_written_out(&self) -> bool {
        self.written
            .as_ref()
            .is_some_and(|written| written.as_ref().is_ok())
    }

    /// b4 is being asked what the checker said.
    pub fn asking_checks(&mut self) {
        self.checks = None;
    }

    /// b4's answer about the patches: what the checker said, or why b4 could not check.
    pub fn checked(&mut self, result: Result<Checks, String>) {
        self.checks = Some(result);
        self.mark = 0;
        self.top = 0;
        self.remark = None;
    }
    /// b4 is being asked to write the messages out. What it wrote before is gone, and no
    /// message of it is open.
    pub fn asking_to_write(&mut self) {
        self.written = None;
        self.writing = true;
        self.opened = None;
    }

    /// The series changed since b4 wrote the messages out: what was written stood for the one
    /// before, and is asked for again where the tab is entered. No message of it is open.
    pub fn stale(&mut self) {
        self.written = None;
        self.written_for = None;
        self.writing = false;
        self.opened = None;
    }

    /// b4's answer about what would go out: where the series stood while b4 was asked, with
    /// the messages, or why b4 wrote none.
    pub fn wrote(&mut self, answer: Result<(Standing, Written), String>) {
        self.written_for = answer.as_ref().ok().map(|(stood, _)| stood.clone());
        self.written = Some(answer.map(|(_, written)| written));
        self.writing = false;
        self.mark = 0;
        self.top = 0;
        self.remark = None;
    }

    /// Whether what was written out stands for the series as the repository holds it now,
    /// said by what says so before a send from the command line: the series at the same
    /// commit, in the work tree with it checked out still, without changes not committed.
    /// `Err` when b4 wrote nothing.
    pub fn stands(&self, git: &Git) -> Result<(), String> {
        self.written_for
            .as_ref()
            .filter(|_| self.is_written_out())
            .ok_or_else(|| String::from("b4 has not written the messages out"))
            .and_then(|stood| stood.stands(git))
    }

    /// What b4 said of collecting into the letter.
    pub fn collected(&mut self, said: String) {
        self.collected = Some(said);
    }

    /// Asks, over the tab, whether what would go out goes out: to the person alone under
    /// the mark, which is b4's `--reflect`.
    pub fn ask_to_send(&mut self, to_myself: ActionStep, to_everyone: ActionStep) {
        self.opened = None;
        self.remark = None;
        self.confirm = Some(Confirm {
            whom: Whom::Myself,
            to_myself,
            to_everyone,
            again: false,
        });
    }

    /// Moves the mark to the other place the series could go.
    pub fn move_the_mark(&mut self) {
        if let Some(confirm) = &mut self.confirm {
            confirm.whom = match confirm.whom {
                Whom::Myself => Whom::Everyone,
                Whom::Everyone => Whom::Myself,
            };
        }
    }

    /// Says yes. The first yes is only noted; the second comes back with the step under the
    /// mark, and whom it sends to. `None` when nothing is asked.
    pub fn said_yes(&mut self) -> Option<(ActionStep, Whom)> {
        let confirm = self.confirm.as_mut()?;
        if !confirm.again {
            confirm.again = true;
            return None;
        }
        Some((
            match confirm.whom {
                Whom::Myself => &confirm.to_myself,
                Whom::Everyone => &confirm.to_everyone,
            }
            .clone(),
            confirm.whom,
        ))
    }

    /// The command under the mark, as it would run: `None` when nothing is asked.
    pub fn command_under_the_mark(&self) -> Option<String> {
        let confirm = self.confirm.as_ref()?;
        let step = match confirm.whom {
            Whom::Myself => &confirm.to_myself,
            Whom::Everyone => &confirm.to_everyone,
        };
        Some(step.shown())
    }

    /// Whether the row numbered `at` among the markable ones stands under the mark.
    fn under(&self, at: usize) -> bool {
        self.confirm.is_none() && at == self.mark
    }

    /// Whether a message is shown as b4 wrote it, over the tab.
    pub fn is_opened(&self) -> bool {
        self.opened.is_some()
    }

    /// The messages b4 wrote out, when it wrote any.
    fn messages(&self) -> &[Whole] {
        self.written
            .as_ref()
            .and_then(|written| written.as_ref().ok())
            .map_or(&[], |written| written.messages.as_slice())
    }

    /// How the title of the box says whether b4 signs.
    fn signing(&self) -> &'static str {
        match self.sign {
            Sign::AsConfigured => "sign",
            Sign::Not => "--no-sign",
        }
    }

    /// What the box shows for `input`, in a width of `room` cells: what stays over what
    /// scrolls, what scrolls, and what stays under it — what it asks. The keys are not said
    /// here: they are the page's action bar, under the box.
    fn parts(&self, input: Input, room: usize) -> Parts {
        let sign = self.signing();
        if let Input::Confirm { again, whom } = input
            && let Some(confirm) = &self.confirm
        {
            return self.confirming(confirm, again, whom, room);
        }
        if input == Input::Message
            && let Some(whole) = self.opened.and_then(|at| self.message(at))
        {
            let mut head = lines_of(&whole.of.subject, Style::new().bold(), room);
            head.extend(lines_of(
                &format!("{} as b4 wrote it", whole.of.name),
                Style::new().add_modifier(Modifier::DIM),
                room,
            ));
            head.extend(addressed(&whole.of, room));
            return Parts {
                title: title(
                    room + 2,
                    vec![
                        format!(" before sending {} · {sign} ", self.branch),
                        format!(" {} · {sign} ", self.branch),
                    ],
                ),
                head,
                body: whole.text.lines().map(said).collect(),
                asked: Vec::new(),
            };
        }
        let mut body = match self.tab {
            Tab::Checks => self.check_rows(),
            Tab::Cover => self.cover_rows(),
            Tab::Send => self.send_rows(),
        };
        if let Some(remark) = &self.remark {
            body.push(said(String::new()));
            body.extend(remark.lines().map(said));
        }
        let tab = format!("{} ({}/3)", self.tab.named(), self.tab.counted());
        Parts {
            title: title(
                room + 2,
                vec![
                    format!(" before sending {} · {sign} · {tab} ", self.branch),
                    format!(" {} · {sign} · {tab} ", self.branch),
                    format!(" {} · {sign} ", self.branch),
                ],
            ),
            head: Vec::new(),
            body,
            asked: Vec::new(),
        }
    }

    /// What the box that asks whether anything goes out shows: over what scrolls, how much
    /// would go out and whom it goes to; what scrolls, the messages — and the commands, where
    /// they are too long to stand beside the places they send to —; and under it, what stays:
    /// what would go out and for which branch, the places the series could go with the mark
    /// on one, and what a yes does.
    fn confirming(&self, confirm: &Confirm, again: bool, whom: Whom, room: usize) -> Parts {
        let messages = self.messages();
        let (to, cc) = recipients(messages);
        let mut counted = Vec::new();
        if self.patches > 0 {
            counted.push(report::plural(self.patches, "patch", "patches"));
        }
        if !messages.is_empty() {
            counted.push(report::plural(messages.len(), "message", "messages"));
        }
        let mut head = Vec::new();
        if !counted.is_empty() {
            head.extend(lines_of(&counted.join(", "), Style::new(), room));
        }
        let mut addressed = Vec::new();
        for (what, whom) in [("to", to), ("cc", cc)] {
            if !whom.is_empty() {
                addressed.extend(lines_of(
                    &format!("{what}: {}", whom.join(", ")),
                    Style::new(),
                    room,
                ));
            }
        }
        if addressed.is_empty() {
            addressed.extend(lines_of("whom it goes to is not named", Style::new(), room));
        }
        head.extend(addressed);
        // A command too long for the row its place is on is said in what scrolls instead,
        // whole: c copies it from there.
        let places = [
            (
                whom == Whom::Myself,
                "to you alone",
                &confirm.to_myself,
                Color::Cyan,
            ),
            (
                whom == Whom::Everyone,
                "to everyone",
                &confirm.to_everyone,
                Color::Yellow,
            ),
        ];
        let beside = |pointed: &str, label: &str, step: &ActionStep| {
            format!("{pointed}{label:<12}  {}", step.shown())
        };
        let fits = |label: &str, step: &ActionStep| {
            render::wrap(&beside("› ", label, step), room).len() == 1
        };
        let mut asked = lines_of(
            &format!("what would go out for {}, and to whom:", self.branch),
            Style::new(),
            room,
        );
        let mut commands = Vec::new();
        for (under, label, step, color) in places {
            let pointed = if under { "› " } else { "  " };
            let shown = if fits(label, step) {
                beside(pointed, label, step)
            } else {
                commands.push(said(format!("  {label}: {}", step.shown())));
                format!("{pointed}{label:<12}  the command is below; c copies it")
            };
            asked.extend(place(under, &shown, color, room));
        }
        let mut body = Vec::new();
        if !commands.is_empty() {
            body.push(said("what b4 would run, as it would have it:"));
            body.extend(commands);
            body.push(said(String::new()));
        }
        body.extend(
            message_rows(messages)
                .into_iter()
                .map(|row| said(row.text())),
        );
        let danger = if again {
            format!(
                "y once more sends it {}. b4 asks once more on the terminal before anything leaves.",
                goes_to(whom)
            )
        } else {
            format!(
                "y says yes to sending it {}; said once more, it sends. b4 asks once more on the terminal before anything leaves.",
                goes_to(whom)
            )
        };
        // What sends to everyone is the one to read as a warning.
        let style = if whom == Whom::Everyone {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        asked.extend(lines_of(&danger, style, room));
        Parts {
            title: title(
                room + 2,
                vec![format!(" sending {} · {} ", self.branch, self.signing())],
            ),
            head,
            body,
            asked,
        }
    }

    fn check_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let checks = self
            .checks
            .as_ref()
            .map(|checks| checks.as_ref().map_err(String::as_str));
        match checks {
            None => rows.push(said("asking b4 what the checker said of the patches…")),
            Some(Err(why)) => rows.extend(complaint(
                &format!("b4 could not check the patches of {}:", self.branch),
                why,
            )),
            Some(Ok(checks)) => match checks.complaint() {
                Some(why) => rows.extend(complaint(
                    &format!("b4 could not check the patches of {}:", self.branch),
                    &why,
                )),
                None => {
                    let mut at = 0;
                    for patch in &checks.patches {
                        rows.push(said(format!(
                            "{} {} {}",
                            report::mark(patch.verdict()),
                            patch.commit,
                            patch.subject
                        )));
                        for finding in &patch.findings {
                            rows.push(Row::Marked(at, format!("    {}", report::said_of(finding))));
                            at += 1;
                        }
                    }
                    rows.push(said(String::new()));
                    rows.push(said(format!("  {}", report::came_out(checks.counted()))));
                }
            },
        }
        rows
    }

    fn cover_rows(&self) -> Vec<Row> {
        let mut rows = vec![said(format!(
            "the cover letter of {}, v{}, as it goes out:",
            self.branch, self.version
        ))];
        if self.recipients.is_empty() {
            rows.push(said("  names no one yet."));
        }
        for (at, (recipient, kept)) in self.recipients.iter().zip(&self.kept).enumerate() {
            rows.push(Row::Marked(
                at,
                format!(
                    "[{}] {}: {}",
                    if *kept { "x" } else { " " },
                    report::named(recipient.tag),
                    recipient.address
                ),
            ));
        }
        if !self.wants.is_empty() {
            rows.push(said(format!(
                "b4 says it wants: {}.",
                self.wants.join(", ")
            )));
        }
        if let Some(words) = &self.collected {
            rows.push(said(String::new()));
            rows.extend(words.lines().map(said));
        }
        rows
    }

    fn send_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let written = self
            .written
            .as_ref()
            .map(|written| written.as_ref().map_err(String::as_str));
        match written {
            None if self.writing => rows.push(said("b4 is writing the messages out…")),
            None => rows.push(said(
                "the messages are not written out for the series as it is now: r has b4 write them.",
            )),
            Some(Err(why)) => {
                rows.extend(complaint("b4 wrote nothing:", why));
                if why.contains("no key configured") {
                    rows.push(said(String::new()));
                    rows.push(said(
                        "S has b4 not sign: for a person who has no key to sign with.",
                    ));
                }
            }
            Some(Ok(written)) => {
                let unsigned = if self.sign == Sign::Not {
                    ", not signed as asked"
                } else {
                    ""
                };
                rows.push(said(format!(
                    "{} as they would go out{unsigned}:",
                    report::plural(written.messages.len(), "message", "messages")
                )));
                for (at, whole) in written.messages.iter().enumerate() {
                    rows.push(Row::Marked(
                        at,
                        format!("{}  {}", whole.of.name, whole.of.subject),
                    ));
                    rows.push(said(format!("    to: {}", whole.of.to.join(", "))));
                    if !whole.of.cc.is_empty() {
                        rows.push(said(format!("    cc: {}", whole.of.cc.join(", "))));
                    }
                }
            }
        }
        rows
    }
}

/// Why b4 could not do what it was asked, in its words.
fn complaint(what: &str, why: &str) -> Vec<Row> {
    let mut rows = vec![said(what), said(String::new())];
    rows.extend(why.trim_end().lines().map(said));
    rows
}

/// Whom a send goes to, in a word.
fn goes_to(whom: Whom) -> &'static str {
    match whom {
        Whom::Myself => "to you alone",
        Whom::Everyone => "to everyone",
    }
}

/// What the box over the page is laid out as: what stays over what scrolls, what scrolls,
/// and what stays under it — what it asks. The keys are not among them: the page's action bar
/// has them, under the box.
struct Parts {
    title: String,
    head: Vec<Line<'static>>,
    body: Vec<Row>,
    asked: Vec<Line<'static>>,
}

/// One row of what the box shows: the mark stands on those that carry their place.
enum Row {
    Said(String),
    Marked(usize, String),
}

impl Row {
    fn text(self) -> String {
        match self {
            Row::Said(text) | Row::Marked(_, text) => text,
        }
    }
}

fn said(text: impl Into<String>) -> Row {
    Row::Said(text.into())
}

/// The messages as rows, each with whom it goes to.
fn message_rows(messages: &[Whole]) -> Vec<Row> {
    let mut rows = Vec::new();
    for (at, whole) in messages.iter().enumerate() {
        rows.push(Row::Marked(
            at,
            format!("{}  {}", whole.of.name, whole.of.subject),
        ));
        rows.push(said(format!("    to: {}", whole.of.to.join(", "))));
        if !whole.of.cc.is_empty() {
            rows.push(said(format!("    cc: {}", whole.of.cc.join(", "))));
        }
    }
    rows
}

/// Whom the messages go to, each named once: `to`, then `cc`.
fn recipients(messages: &[Whole]) -> (Vec<String>, Vec<String>) {
    let mut to = Vec::new();
    let mut cc = Vec::new();
    for message in messages {
        for address in &message.of.to {
            if !to.contains(address) {
                to.push(address.clone());
            }
        }
        for address in &message.of.cc {
            if !cc.contains(address) {
                cc.push(address.clone());
            }
        }
    }
    (to, cc)
}

/// A text as lines of `room` cells at most, in one style.
fn lines_of(text: &str, style: Style, room: usize) -> Vec<Line<'static>> {
    text.lines()
        .flat_map(|line| {
            render::wrap(&render::printable(line), room)
                .into_iter()
                .map(|piece| Line::from(vec![Span::styled(piece, style)]))
        })
        .collect()
}

/// Whom a message goes to, as lines: `to`, and `cc` when it names any.
fn addressed(outgoing: &Outgoing, room: usize) -> Vec<Line<'static>> {
    let mut lines = lines_of(
        &format!("to: {}", outgoing.to.join(", ")),
        Style::new(),
        room,
    );
    if !outgoing.cc.is_empty() {
        lines.extend(lines_of(
            &format!("cc: {}", outgoing.cc.join(", ")),
            Style::new(),
            room,
        ));
    }
    lines
}

/// A place the series could go, as lines of the box: reversed, in its color, when the mark
/// stands on it; in its color still when it does not.
fn place(under: bool, text: &str, color: Color, room: usize) -> Vec<Line<'static>> {
    let style = if under {
        Style::new()
            .bg(color)
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::new().fg(color)
    };
    render::wrap(text, room)
        .into_iter()
        .map(|piece| Line::from(vec![Span::styled(pad(&piece, room), style)]))
        .collect()
}

/// A text padded with spaces to `room` cells, that a bar of it runs the whole width.
fn pad(text: &str, room: usize) -> String {
    let width = render::spanned_width(&[Span::raw(text)]);
    let mut padded = String::from(text);
    for _ in width..room {
        padded.push(' ');
    }
    padded
}

/// Draws the box over the page for `input`: its title; what stays over what scrolls; and what
/// scrolls, with the row under the mark pointed at and kept in view. What it asks stays
/// under all of that; the keys are the page's, in its action bar.
pub fn draw(frame: &mut Frame, flight: &Flight, input: Input, over: Rect) {
    let width = 110.min(over.width);
    let room = usize::from(width.saturating_sub(4));
    let parts = flight.parts(input, room);
    let mut lines: Vec<Line> = Vec::with_capacity(parts.body.len());
    let mut marks: Vec<(usize, usize)> = Vec::new();
    for row in &parts.body {
        let (text, at) = match row {
            Row::Said(text) => (text, None),
            Row::Marked(at, text) => (text, Some(*at)),
        };
        if let Some(at) = at {
            marks.push((at, lines.len()));
        }
        let pointed = at.is_some_and(|at| flight.under(at));
        for (n, piece) in render::wrap(&render::printable(text), room)
            .into_iter()
            .enumerate()
        {
            let point = if n == 0 && pointed {
                "› ".cyan().bold()
            } else {
                "  ".into()
            };
            lines.push(Line::from(vec![point, piece.into()]));
        }
    }
    // The box leaves a line above and below it.
    let inner = usize::from(over.height.saturating_sub(2).saturating_sub(2));
    // What stays is never scrolled away: what the box asks first, then whom it goes to. What
    // scrolls gives way, down to nothing. Of what it asks, where the box is too small for all
    // of it, its first line goes first: what a yes does, and to whom, are the last.
    let from = parts.asked.len().saturating_sub(inner).min(1);
    let kept = &parts.asked[from..];
    let asked = kept.len().min(inner);
    let head = parts.head.len().min(inner.saturating_sub(asked));
    let shown = lines
        .len()
        .min(inner.saturating_sub(asked).saturating_sub(head));
    // A line between what scrolls and what stays under it, where the box has a row to spare.
    let gap = usize::from(asked + head + shown < inner);
    // Scrolled no further than its last line, and never off the row under the mark.
    let last = lines.len().saturating_sub(shown);
    let mut top = usize::from(flight.top).min(last);
    if let Some(line) = marks
        .iter()
        .find(|(at, _)| flight.under(*at))
        .map(|(_, line)| *line)
        && (line < top || line >= top + shown)
    {
        top = line.saturating_sub(1).min(last);
    }
    let height = u16::try_from(asked + head + shown + gap + 2).unwrap_or(u16::MAX);
    let area = centered(over, width, height);
    frame.render_widget(Clear, area);
    let block = Block::bordered().title(parts.title);
    let inside = block.inner(area);
    frame.render_widget(block, area);
    let [over, middle, _gap, under] = Layout::vertical([
        Constraint::Length(u16::try_from(head).unwrap_or(u16::MAX)),
        Constraint::Length(u16::try_from(shown).unwrap_or(u16::MAX)),
        Constraint::Length(u16::try_from(gap).unwrap_or(u16::MAX)),
        Constraint::Length(u16::try_from(asked).unwrap_or(u16::MAX)),
    ])
    .areas(inside);
    frame.render_widget(Paragraph::new(parts.head), over);
    frame.render_widget(
        Paragraph::new(lines).scroll((u16::try_from(top).unwrap_or(u16::MAX), 0)),
        middle,
    );
    frame.render_widget(Paragraph::new(kept), under);
}

/// The title of a box `width` cells wide from border to border: the first of `said` it
/// holds whole, each saying less than the one before it; none, and the last of them, cut,
/// ending in an ellipsis.
fn title(width: usize, mut said: Vec<String>) -> String {
    let least = said.pop().unwrap_or_default();
    said.into_iter()
        .find(|text| render::spanned_width(&[Span::raw(text.as_str())]) <= width)
        .unwrap_or_else(|| render::cut(&least, width).into_owned())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// What b4 says of two patches, without the marks it paints: what `Checks::read` reads
    /// of it then.
    const SAID: &str = "1a2b3c4d5e6f: probe: add a variable
  check: a.c:3: ERROR: do not use C99 // comments
  check: a.c:5: WARNING: missing a blank line after declarations
fedcba987654: probe: return it
Success: 1, Warning: 1, Error: 1
";

    fn flight() -> Flight {
        Flight::of(&crate::tui::bench::series("b4/probe", &[1]))
    }

    /// A repository of the test's own with `b4/probe` checked out, and where a series on it
    /// stands: what b4 wrote out stands for that.
    fn standing() -> (tempfile::TempDir, Standing) {
        let repo = tempfile::tempdir().expect("a repository");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .expect("git runs");
            assert!(
                output.status.success(),
                "git {} was refused: {}{}",
                args.join(" "),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            output
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Probe",
            "-c",
            "user.email=probe@example.org",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "probe: add a variable",
        ]);
        git(&["branch", "-q", "-M", "b4/probe"]);
        let mut held = crate::tui::bench::series("b4/probe", &[1]);
        held.tip = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
            .trim_end()
            .to_string();
        held.worktree = Some(repo.path().to_path_buf());
        let stood = Standing::of(
            &Git::at(repo.path()).expect("the repository is found"),
            &held,
        )
        .expect("the branch is checked out, without changes not committed");
        (repo, stood)
    }

    /// The mode the box is in, as the page sees it.
    fn input_of(flight: &Flight) -> Input {
        if let Some(confirm) = &flight.confirm {
            Input::Confirm {
                again: confirm.again,
                whom: confirm.whom,
            }
        } else if flight.is_opened() {
            Input::Message
        } else {
            Input::Panel { tab: flight.tab() }
        }
    }

    /// What the box is laid out as for the mode it is in, in a box wide enough to break no line.
    fn parts_of(flight: &Flight) -> Parts {
        flight.parts(input_of(flight), 200)
    }

    /// What stays under what the box that asks shows, a line each, trailing spaces cut.
    fn asked_of(flight: &Flight) -> Vec<String> {
        parts_of(flight)
            .asked
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect()
    }

    /// What the box shows, as one text: what stays over what scrolls, what scrolls, and what stays under it.
    fn text_of(flight: &Flight) -> String {
        let parts = parts_of(flight);
        parts
            .head
            .iter()
            .map(|line| line.to_string())
            .chain(parts.body.into_iter().map(Row::text))
            .chain(parts.asked.iter().map(|line| line.to_string()))
            .map(|line| line.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What the box drew on a terminal of `cols` by `rows`, line by line, trailing spaces
    /// cut. The keys are not among them: they are the page's action bar.
    fn drawn(flight: &Flight, input: Input, cols: u16, rows: u16) -> Vec<String> {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows))
            .expect("a terminal of the test's");
        terminal
            .draw(|frame| draw(frame, flight, input, frame.area()))
            .expect("a drawing on it");
        let buffer = terminal.backend().buffer();
        (0..rows)
            .map(|row| {
                (0..cols)
                    .map(|col| buffer[(col, row)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn the_findings_are_rows_the_mark_walks_and_the_one_under_it_is_found() {
        let mut flight = flight();
        assert!(flight.finding().is_none());
        assert!(text_of(&flight).starts_with("asking b4 what the checker said"));
        flight.checked(Ok(Checks::read(SAID)));

        let rows = flight.parts(input_of(&flight), 106).body;
        let marked: Vec<(usize, &str)> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Marked(at, text) => Some((*at, text.as_str())),
                Row::Said(_) => None,
            })
            .collect();
        assert_eq!(
            marked,
            [
                (0, "    check: a.c:3: ERROR: do not use C99 // comments"),
                (
                    1,
                    "    check: a.c:5: WARNING: missing a blank line after declarations"
                ),
            ]
        );
        let text = text_of(&flight);
        assert!(
            text.contains("✗ 1a2b3c4d5e6f probe: add a variable")
                && text.contains("\n  1 patch passed, 1 warning, 1 error"),
            "{text}"
        );

        let line = |flight: &Flight| {
            flight
                .finding()
                .map(|(patch, finding)| (patch, finding.line))
        };
        assert_eq!(line(&flight), Some((0, Some(3))));
        flight.step_mark(1);
        assert_eq!(line(&flight), Some((0, Some(5))));
        // No further than the last one, and no back before the first.
        flight.step_mark(1);
        assert_eq!(line(&flight), Some((0, Some(5))));
        flight.step_mark(-5);
        assert_eq!(line(&flight), Some((0, Some(3))));
    }

    #[test]
    fn what_b4_could_not_do_is_its_own_words_and_nothing_stands_under_the_mark() {
        let mut flight = flight();
        flight.checked(Err(String::from("is checked out in no work tree\n")));
        let text = text_of(&flight);
        assert!(
            text.contains(
                "b4 could not check the patches of b4/probe:\n\nis checked out in no work tree"
            ),
            "{text}"
        );
        assert!(flight.finding().is_none());

        // b4 saying nothing of any patch is its complaint.
        flight.checked(Ok(Checks::read("CRITICAL: no series here\n")));
        assert!(
            text_of(&flight).contains(
                "b4 could not check the patches of b4/probe:\n\nCRITICAL: no series here"
            )
        );
    }

    #[test]
    fn the_tabs_walk_round_and_the_mark_starts_over_in_each() {
        let mut flight = flight();
        flight.checked(Ok(Checks::read(SAID)));
        flight.step_mark(1);
        flight.step_tab(true);
        assert_eq!(flight.tab, Tab::Cover);
        flight.step_tab(true);
        assert_eq!(flight.tab, Tab::Send);
        flight.step_tab(true);
        assert_eq!(flight.tab, Tab::Checks, "a walk round");
        assert_eq!(
            flight.finding().map(|(_, finding)| finding.line),
            Some(Some(3))
        );

        flight.step_tab(false);
        assert_eq!(flight.tab, Tab::Send);
        flight.step_tab(false);
        assert_eq!(flight.tab, Tab::Cover);
        assert!(
            text_of(&flight)
                .contains("the cover letter of b4/probe, v2, as it goes out:\n  names no one yet.")
        );
    }

    #[test]
    fn a_recipient_is_kept_or_dropped_by_the_mark_and_a_message_is_opened_and_left() {
        let mut held = crate::tui::bench::series("b4/probe", &[1]);
        held.cover.lines.extend([
            String::new(),
            String::from("To: Alice Maintainer <alice@example.org>"),
            String::from("Cc: list-a@lists.example.org"),
        ]);
        let mut flight = Flight::of(&held);
        flight.step_tab(true);
        assert_eq!(flight.tab, Tab::Cover);
        let text = text_of(&flight);
        assert!(
            text.contains(
                "[x] To: Alice Maintainer <alice@example.org>\n[x] Cc: list-a@lists.example.org"
            ),
            "{text}"
        );
        assert_eq!(flight.kept(), [true, true]);
        flight.toggle_kept();
        assert_eq!(flight.kept(), [false, true]);
        flight.step_mark(1);
        flight.toggle_kept();
        assert_eq!(flight.kept(), [false, false]);
        assert!(text_of(&flight).contains("[ ] Cc: list-a@lists.example.org"));

        // What b4 says of collecting stays with the tab.
        flight.collected(String::from("+ To: Series List <series@example.org>"));
        assert!(text_of(&flight).contains("\n\n+ To: Series List <series@example.org>"));

        flight.wrote(Err(String::from(
            "`b4 send -o …` in /repo: exited with status 1: CRITICAL: Error signing: no key configured",
        )));
        flight.step_tab(true);
        let text = text_of(&flight);
        assert!(
            text.contains("b4 wrote nothing:")
                && text.contains("S has b4 not sign: for a person who has no key to sign with."),
            "{text}"
        );
        let (_repo, stood) = standing();
        flight.wrote(Ok((
            stood,
            Written {
                messages: vec![Whole {
                    of: Outgoing {
                        name: String::from("0000-cover-letter.patch.eml"),
                        subject: String::from("[PATCH v2 0/1] probe: a series"),
                        to: vec![String::from("List <list@example.org>")],
                        cc: Vec::new(),
                    },
                    text: String::from("From: Probe <probe@example.org>\n\nnothing"),
                }],
            },
        )));
        let text = text_of(&flight);
        assert!(
            text.contains(concat!(
                "1 message as they would go out:\n",
                "0000-cover-letter.patch.eml  [PATCH v2 0/1] probe: a series\n",
                "    to: List <list@example.org>",
            )),
            "{text}"
        );
        flight.open_message();
        assert!(
            text_of(&flight).starts_with(concat!(
                "[PATCH v2 0/1] probe: a series\n",
                "0000-cover-letter.patch.eml as b4 wrote it\n",
                "to: List <list@example.org>\n",
                "From: Probe <probe@example.org>\n\nnothing"
            )),
            "the subject and whom it goes to stay over the message: {}",
            text_of(&flight)
        );
        flight.open_message();
        assert!(
            text_of(&flight).contains("[PATCH v2 0/1] probe: a series"),
            "the list again"
        );

        // Not signing stands for nothing that was written out: b4 is asked again.
        assert_eq!(flight.toggle_sign(), Sign::Not);
        assert!(text_of(&flight).contains("the messages are not written out"));
        flight.asking_to_write();
        assert!(text_of(&flight).contains("b4 is writing the messages out"));
    }

    #[test]
    fn marks_follow_who_they_are_for_as_the_letter_changes() {
        let mut held = crate::tui::bench::series("b4/probe", &[1]);
        let lines = |names: &[&str]| {
            std::iter::once(String::from("probe: a series"))
                .chain(
                    names
                        .iter()
                        .map(|name| format!("{name} <{name}@example.org>")),
                )
                .collect()
        };
        held.cover.lines = lines(&["To: alice", "Cc: list"]);
        let mut flight = Flight::of(&held);
        flight.toggle_kept();
        assert_eq!(flight.kept(), [false, true]);

        // b4 collected one more: the two there stay as marked, the new one is kept.
        held.cover.lines = lines(&["To: alice", "Cc: list", "Cc: dev"]);
        flight.adopt(&held);
        assert_eq!(flight.kept(), [false, true, true]);

        // The letter was written as marked: who was dropped is gone.
        held.cover.lines = lines(&["Cc: list"]);
        flight.adopt(&held);
        assert_eq!(flight.kept(), [true]);
    }
    /// A step that sends as `words` say.
    fn sending(words: &[&str]) -> ActionStep {
        ActionStep {
            argv: words.iter().map(|word| word.to_string()).collect(),
            stdin: None,
            cwd: std::env::temp_dir(),
            env: std::collections::BTreeMap::new(),
            risk: loreroll_core::model::Risk::Send,
            summary: String::from("sends"),
        }
    }

    #[test]
    fn sending_is_asked_with_the_person_alone_under_the_mark_until_it_is_moved() {
        let to_myself = sending(&["b4", "send", "--reflect"]);
        let to_everyone = sending(&["b4", "send"]);
        let mut flight = flight();
        assert!(flight.said_yes().is_none(), "nothing is asked yet");

        flight.ask_to_send(to_myself.clone(), to_everyone.clone());
        let parts = parts_of(&flight);
        assert_eq!(
            parts
                .head
                .iter()
                .map(|line| line.to_string())
                .collect::<Vec<_>>(),
            ["whom it goes to is not named"],
            "nothing was written out"
        );
        let asked = asked_of(&flight);
        assert_eq!(
            asked,
            [
                "what would go out for b4/probe, and to whom:",
                "› to you alone  b4 send --reflect",
                "  to everyone   b4 send",
                "y says yes to sending it to you alone; said once more, it sends. b4 asks once more on the terminal before anything leaves.",
            ],
            "{asked:#?}"
        );
        assert_eq!(
            flight.command_under_the_mark().as_deref(),
            Some("b4 send --reflect")
        );
        // Nothing is sent before yes was said twice.
        assert_eq!(flight.said_yes(), None, "the first yes is only noted");
        let asked = asked_of(&flight);
        assert_eq!(
            asked[3],
            "y once more sends it to you alone. b4 asks once more on the terminal before anything leaves."
        );
        assert_eq!(flight.said_yes(), Some((to_myself.clone(), Whom::Myself)));

        flight.ask_to_send(to_myself.clone(), to_everyone.clone());
        flight.move_the_mark();
        let asked = asked_of(&flight);
        assert_eq!(
            asked[1..3],
            [
                "  to you alone  b4 send --reflect",
                "› to everyone   b4 send",
            ],
            "the mark is on everyone"
        );
        assert_eq!(flight.command_under_the_mark().as_deref(), Some("b4 send"));
        assert_eq!(flight.said_yes(), None);
        assert_eq!(flight.said_yes(), Some((to_everyone, Whom::Everyone)));
    }

    #[test]
    fn the_send_tab_is_entered_with_the_messages_asked_for_once_the_series_changed() {
        let mut flight = flight();
        assert!(!flight.step_tab(true), "the cover letter asks for nothing");
        assert!(flight.step_tab(true), "nothing was written out yet");
        flight.asking_to_write();
        assert!(
            !flight.step_tab(false) && !flight.step_tab(true),
            "b4 is writing"
        );
        let (_repo, stood) = standing();
        flight.wrote(Ok((
            stood,
            Written {
                messages: Vec::new(),
            },
        )));
        assert!(
            !flight.step_tab(true) && !flight.step_tab(true),
            "what was written out is there, and a walk round asks for nothing"
        );
        flight.stale();
        assert!(
            flight.step_tab(true),
            "asked for again once the series changed"
        );
    }

    /// The lines as one text, the box's borders gone and runs of spaces one: what was
    /// broken at a space reads as one again.
    fn read(lines: &[String]) -> String {
        lines
            .iter()
            .flat_map(|line| line.trim_matches('│').split_whitespace())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_box_that_asks_keeps_whom_it_goes_to_and_what_a_yes_does_in_view_on_a_small_terminal() {
        let mut held = crate::tui::bench::series("b4/probe", &[1]);
        let commit = |n: usize| loreroll_core::git::Commit {
            id: format!("{n:040x}"),
            parents: Vec::new(),
            author: String::from("Probe <probe@example.org>"),
            date: String::from("2026-12-07T10:00:00+00:00"),
            seconds: 0,
            subject: format!("probe: patch {n}"),
        };
        held.patches = (1..=11).map(commit).collect();
        let (_repo, stood) = standing();
        let mut flight = Flight::of(&held);
        flight.wrote(Ok((
            stood,
            Written {
                messages: (1..=11)
                    .map(|at| Whole {
                        of: Outgoing {
                            name: format!("{at:04}-probe.patch.eml"),
                            subject: format!(
                                "[PATCH v2 {at}/11] probe: a change whose subject is long enough to run past a narrow line"
                            ),
                            to: vec![
                                String::from("Alice Maintainer <alice@example.org>"),
                                String::from("Bob Builder <bob@example.org>"),
                            ],
                            cc: vec![String::from("list <lists.example.org>")],
                        },
                        text: format!("From: Probe <probe@example.org>\n\npatch {at}"),
                    })
                    .collect(),
            },
        )));
        let to_myself = sending(&[
            "b4",
            "send",
            "--reflect",
            "--to",
            "alice@example.org",
            "--cc",
            "bob@example.org",
            "--cc",
            "list@lists.example.org",
            "-o",
            "/tmp/loreroll-preview-room",
        ]);
        let to_everyone = sending(&["b4", "send"]);
        let command = to_myself.shown();
        flight.ask_to_send(to_myself.clone(), to_everyone.clone());
        let asking = Input::Confirm {
            again: false,
            whom: Whom::Myself,
        };

        // The command to you alone is too long for the row its place is on: it is said in
        // what scrolls instead, whole, and its place points down to it. What is copied is
        // the command all the same.
        let asked_in = |flight: &Flight, room: usize| {
            flight
                .parts(asking, room)
                .asked
                .iter()
                .map(|line| line.to_string().trim_end().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            asked_in(&flight, 56)[1..3],
            [
                "› to you alone  the command is below; c copies it",
                "  to everyone   b4 send",
            ],
            "{:#?}",
            asked_in(&flight, 56)
        );
        // In a box wide enough, it stands beside its place.
        assert_eq!(
            asked_in(&flight, 200)[1..3],
            [
                format!("› to you alone  {command}").as_str(),
                "  to everyone   b4 send",
            ],
            "{:#?}",
            asked_in(&flight, 200)
        );

        assert_eq!(
            flight.command_under_the_mark().as_deref(),
            Some(command.as_str())
        );
        // Nothing is sent before yes was said twice.
        assert_eq!(flight.said_yes(), None);
        assert_eq!(flight.said_yes(), Some((to_myself.clone(), Whom::Myself)));
        flight.ask_to_send(to_myself, to_everyone);

        // Scrolled or not, on a small terminal or a large one: what the box asks, whom it
        // goes to, and the branch it goes for stay in view.
        for (cols, rows) in [(60, 14), (60, 16), (60, 18), (70, 20), (100, 24)] {
            for scrolled in [0, 5] {
                flight.top = scrolled;
                let lines = drawn(&flight, asking, cols, rows);
                let whole = read(&lines);
                assert!(
                    lines
                        .iter()
                        .any(|line| line.contains(" sending b4/probe · sign ")),
                    "the branch, and whether b4 signs:\n{lines:#?}"
                );
                let in_view = [
                    "11 patches, 11 messages",
                    "Alice Maintainer <alice@example.org>",
                    "Bob Builder <bob@example.org>",
                    "list <lists.example.org>",
                    "the command is below; c copies it",
                    "to everyone b4 send",
                    "y says yes to sending it to you alone",
                    "b4 asks once more on the terminal before anything leaves.",
                ];
                for said in in_view {
                    assert!(
                        whole.contains(said),
                        "{said} is in view on {cols}x{rows}:\n{lines:#?}"
                    );
                }
            }
        }
        // From its first line, where there is room for it, the command is in what scrolls.
        flight.top = 0;
        for (cols, rows) in [(70, 20), (100, 24)] {
            let lines = drawn(&flight, asking, cols, rows);
            assert!(
                read(&lines).contains(&command),
                "the command, whole, on {cols}x{rows}:\n{lines:#?}"
            );
        }
        // On a terminal too small for all of it, what scrolls gives way first — 14 rows to
        // the box alone are 16 on the page, under its two bars —: no message is in view, and
        // none of the above went with them.
        flight.top = 5;
        let lines = drawn(&flight, asking, 60, 14);
        assert!(
            !lines.join(" ").contains("probe.patch.eml"),
            "what scrolls gave way:\n{lines:#?}"
        );
        assert!(
            read(&lines).contains("y says yes to sending it to you alone"),
            "{lines:#?}"
        );
    }

    #[test]
    fn a_message_keeps_its_subject_and_whom_it_goes_to_in_view_while_its_text_scrolls() {
        let (_repo, stood) = standing();
        let mut flight = flight();
        flight.wrote(Ok((
            stood,
            Written {
                messages: vec![Whole {
                    of: Outgoing {
                        name: String::from("0001-probe.patch.eml"),
                        subject: String::from(
                            "[PATCH v2 1/1] probe: add a variable, with a subject long enough to run past a narrow line",
                        ),
                        to: vec![String::from("Alice Maintainer <alice@example.org>")],
                        cc: vec![String::from("list <lists.example.org>")],
                    },
                    text: format!(
                        "From: Probe <probe@example.org>\n\n{}",
                        (0..40)
                            .map(|n| format!("line {n} of the message\n"))
                            .collect::<String>()
                    ),
                }],
            },
        )));
        flight.step_tab(true);
        flight.step_tab(true);
        flight.open_message();
        assert!(flight.is_opened());
        for (cols, rows) in [(60, 16), (60, 18), (70, 20), (100, 24)] {
            flight.top = 0;
            let whole = drawn(&flight, Input::Message, cols, rows).join(" ");
            assert!(
                whole.contains("line 0 of the message"),
                "from its first line:\n{whole}"
            );
            flight.top = 6;
            let lines = drawn(&flight, Input::Message, cols, rows);
            let whole = read(&lines);
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains(" before sending b4/probe · sign ")),
                "{lines:#?}"
            );
            assert!(
                whole.contains("0001-probe.patch.eml as b4 wrote it"),
                "the message's name, under its subject:\n{lines:#?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("│[PATCH v2 1/1] probe: add a variable")),
                "its subject:\n{lines:#?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("to: Alice Maintainer <alice@example.org>"))
                    && lines
                        .iter()
                        .any(|line| line.contains("cc: list <lists.example.org>")),
                "whom it goes to stays over it:\n{lines:#?}"
            );
            assert!(
                !whole.contains("line 0 of the message") && whole.contains("line 4 of the message"),
                "the text scrolled, and nothing else did:\n{lines:#?}"
            );
        }
    }
}
