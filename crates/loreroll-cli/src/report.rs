//! What `--json` prints.

use std::path::Path;

use serde::Serialize;

use loreroll_core::b4::{Collected, ShowInfo};
use loreroll_core::checks::{Checks, Counted, Finding, Verdict};
use loreroll_core::cover::{self, Recipient, Tag};
use loreroll_core::local::{LocalPatch, Series};
use loreroll_core::model::{ActionPlan, ActionStep, AnchoredThread, MsgId};
use loreroll_core::review::{CommentStatus, Review, Summary};
use loreroll_core::send::{self, Sign};
use loreroll_core::{ENGINE_REVISION, Error, SCHEMA_VERSION};

use crate::Failure;

/// A thread that was brought in, with the version numbers of what produced it.
#[derive(Serialize)]
struct Opened<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// Says so when an older copy stood in for the archive's.
    loaded: Loaded<'a>,
    thread: &'a AnchoredThread,
}

#[derive(Serialize)]
struct Loaded<'a> {
    error: &'a Option<String>,
}

/// Why a thread could not be brought in.
#[derive(Serialize)]
pub struct Refused {
    pub kind: &'static str,
    pub message: String,
    /// Status the archive answered with, when it answered.
    pub status: Option<u16>,
    /// Seconds the archive asked to be left alone for, when it said.
    pub retry_after: Option<u64>,
}

/// The thread as one JSON document.
pub fn opened(thread: &AnchoredThread, error: &Option<String>) -> serde_json::Result<String> {
    document(
        &Opened {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            loaded: Loaded { error },
            thread,
        },
        true,
    )
}

/// The failure as one JSON document.
pub fn refused(failure: &Failure) -> serde_json::Result<String> {
    let refused = match failure {
        Failure::Core(Error::Backoff {
            status,
            retry_after,
            ..
        }) => Refused {
            kind: "backoff",
            message: failure.to_string(),
            status: Some(*status),
            retry_after: *retry_after,
        },
        Failure::Core(error) => Refused {
            kind: kind(error),
            message: error.to_string(),
            status: None,
            retry_after: None,
        },
        Failure::Io(error) => Refused {
            kind: "io",
            message: error.to_string(),
            status: None,
            retry_after: None,
        },
        Failure::Said(sentence) => Refused {
            kind: "refused",
            message: sentence.clone(),
            status: None,
            retry_after: None,
        },
    };
    document(&refused, false)
}

fn kind(error: &Error) -> &'static str {
    match error {
        Error::EmptyThread => "empty_thread",
        Error::TooLarge { .. } => "too_large",
        Error::Io { .. } => "io",
        Error::Backoff { .. } => "backoff",
        Error::InvalidLocator { .. } => "invalid_locator",
        Error::Fetch { .. } => "fetch",
        Error::State { .. } => "state",
        Error::Branch { .. } => "branch",
        Error::Command { .. } => "command",
        Error::Unrecorded { .. } => "unrecorded",
        Error::NoVersion { .. } => "no_version",
        Error::Uncached { .. } => "uncached",
    }
}

/// The value as one JSON document. A control character that JSON lets through as it is —
/// DEL and the C1 range — is written as an escape: mail is written by other people, and
/// nothing loreroll prints is to be taken for a terminal command.
fn document<T: Serialize>(value: &T, pretty: bool) -> serde_json::Result<String> {
    let json = if pretty {
        serde_json::to_string_pretty(value)?
    } else {
        serde_json::to_string(value)?
    };
    // Outside a string JSON has nothing but its own ASCII: these are inside one.
    Ok(json
        .chars()
        .map(|c| {
            if matches!(c, '\u{7f}' | '\u{80}'..='\u{9f}') {
                format!("\\u{:04x}", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect())
}

/// The series of a repository, as one JSON document.
#[derive(Serialize)]
pub struct Status<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// The top level of the work tree loreroll was started in.
    pub root: &'a Path,
    /// The branch checked out there.
    pub current: Option<&'a str>,
    pub series: Vec<Found<'a>>,
    /// Branches b4 manages whose cover letter cannot be read, and why.
    pub unreadable: Vec<Unreadable<'a>>,
}

impl<'a> Status<'a> {
    pub fn new(
        root: &'a Path,
        current: Option<&'a str>,
        series: Vec<Found<'a>>,
        unreadable: Vec<Unreadable<'a>>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            root,
            current,
            series,
            unreadable,
        }
    }

    /// The document as one JSON text.
    pub fn json(&self) -> serde_json::Result<String> {
        document(self, true)
    }

    /// The same, as lines for a terminal or a pipe, with no newline after the last.
    pub fn text(&self) -> String {
        let mut lines = Vec::new();
        match self.current {
            Some(current) => lines.push(format!("{} on {current}", self.root.display())),
            None => lines.push(format!(
                "{} with no branch checked out",
                self.root.display()
            )),
        }
        for found in &self.series {
            let mut stood = Vec::new();
            if found.elsewhere {
                stood.push(String::from("in a work tree of its own"));
            }
            if found.dirty {
                stood.push(String::from("with changes not committed"));
            }
            let stood = if stood.is_empty() {
                String::new()
            } else {
                format!(" ({})", stood.join(", "))
            };
            let count = if found.patches_known {
                plural(found.patches.len(), "patch", "patches")
            } else {
                String::from("patches not known")
            };
            lines.push(format!(
                "{} v{} {count}{stood}",
                found.branch, found.revision
            ));
            for patch in &found.patches {
                lines.push(format!(
                    "  {} {}",
                    &patch.commit[..patch.commit.len().min(7)],
                    patch.subject
                ));
            }
            if let Some(info) = found.b4 {
                let wants = wants(info);
                if !wants.is_empty() {
                    lines.push(format!("  b4: {}", wants.join("; ")));
                }
            }
            if let Some(why) = found.refused {
                lines.push(format!("  b4 said nothing: {why}"));
            }
            match (found.sent, &found.review) {
                (None, _) => lines.push(String::from("  not sent yet")),
                (Some(_), Some(review)) => {
                    let summary = &review.summary;
                    let mut said = vec![plural(summary.comments, "comment", "comments")];
                    if summary.ticked > 0 {
                        said.push(format!("{} ticked", summary.ticked));
                    }
                    if summary.outdated > 0 {
                        said.push(format!("{} outdated", summary.outdated));
                    }
                    for (tag, of) in &summary.trailers {
                        said.push(format!("{tag}: {of}"));
                    }
                    lines.push(format!(
                        "  review of v{}: {}",
                        summary.version,
                        said.join(", ")
                    ));
                }
                (Some(version), None) => {
                    let why = found.unreviewed.unwrap_or("it was not read");
                    lines.push(format!(
                        "  the review of v{version} could not be read: {why}"
                    ));
                }
            }
            if let Some(notice) = found.notice {
                lines.push(format!("  {notice}"));
            }
        }
        for unreadable in &self.unreadable {
            lines.push(format!(
                "{}: its cover letter cannot be read: {}",
                unreadable.branch, unreadable.reason
            ));
        }
        lines.join("\n")
    }
}

#[derive(Serialize)]
pub struct Unreadable<'a> {
    pub branch: &'a str,
    pub reason: &'a str,
}

/// A series as the repository holds it, with what was read of it.
#[derive(Serialize)]
pub struct Found<'a> {
    /// The branch the series is on, as b4 names it.
    pub branch: &'a str,
    /// The change-id the series carries, when it carries one.
    pub change_id: Option<&'a str>,
    /// The title of the cover letter.
    pub title: &'a str,
    /// The version the series is working towards: one more than the last one sent.
    pub revision: u32,
    /// The patches as the branch holds them, oldest first.
    pub patches: Vec<Patch<'a>>,
    /// Whether the patches are known. A series that starts where only b4 can say has none
    /// here until b4 says.
    pub patches_known: bool,
    /// The branch is checked out in a work tree other than the one loreroll was started in.
    pub elsewhere: bool,
    /// That work tree has changes to tracked files that were not committed.
    pub dirty: bool,
    /// What b4 says of the series: `None` when it said nothing, which `refused` says why.
    pub b4: Option<&'a ShowInfo>,
    pub refused: Option<&'a str>,
    /// The version sent last, when one was.
    pub sent: Option<u32>,
    /// What the review of that version comes to: `None` when none was sent or it could not
    /// be read, which `unreviewed` says why.
    pub review: Option<ReviewReport>,
    pub unreviewed: Option<&'a str>,
    /// Why the thread the review was read from is not the archive's latest word, when it is
    /// not.
    pub notice: Option<&'a str>,
}

/// Aggregate review summary plus additive per-comment segment status for `status --json`.
#[derive(Serialize)]
pub struct ReviewReport {
    #[serde(flatten)]
    pub summary: Summary,
    pub items: Vec<CommentStatus>,
}

impl<'a> Found<'a> {
    /// The series with what was read of it. `root` is the work tree loreroll was started in.
    /// `include_items` builds per-comment status entries for `--json` output and skips them on
    /// the plain-text path where only aggregate summary counts are rendered.
    pub fn of(series: &'a Series, read: &'a Read, root: &Path, include_items: bool) -> Self {
        let tracking = &series.cover.tracking.series;
        Self {
            branch: &series.branch,
            change_id: tracking.change_id.as_deref(),
            title: series.subject(),
            revision: tracking.revision,
            patches: read
                .patches()
                .iter()
                .map(|patch| Patch {
                    commit: &patch.commit,
                    subject: &patch.subject,
                    author: &patch.author,
                    date: patch.date,
                    files: patch.files.iter().map(|file| file.path.as_str()).collect(),
                })
                .collect(),
            patches_known: series.patches_known(),
            elsewhere: series.worktree.as_deref().is_some_and(|at| at != root),
            dirty: series.dirty,
            b4: series.said.as_ref(),
            refused: series.unsaid.as_deref(),
            sent: read.sent,
            review: read.review.as_ref().map(|review| ReviewReport {
                summary: review.summary(),
                items: if include_items {
                    review.items()
                } else {
                    Vec::new()
                },
            }),
            unreviewed: read.unreviewed.as_deref(),
            notice: read
                .review
                .as_ref()
                .and_then(|review| review.notice.as_deref()),
        }
    }
}

/// What came of asking b4 about the trailers of a series, as lines or as one JSON document.
#[derive(Serialize)]
pub struct Trailers<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// The branch the trailers go on.
    pub branch: &'a str,
    /// The sent version whose review collected them.
    pub version: u32,
    /// The Message-ID the thread is under.
    pub msgid: &'a MsgId,
    /// `would_add` when b4 lists trailers it would add, `nothing_to_add` when it found
    /// none, `done` when it was let to add them.
    pub result: &'static str,
    /// What b4 said, when it had something to list or to report.
    pub b4: Option<&'a str>,
}

impl<'a> Trailers<'a> {
    /// What came of `collected`, asked of the review of `version` of the series on
    /// `branch`.
    pub fn of(branch: &'a str, version: u32, msgid: &'a MsgId, collected: &'a Collected) -> Self {
        let (result, b4) = match collected {
            Collected::WouldAdd { listed, .. } => ("would_add", Some(listed.as_str())),
            Collected::NothingToAdd => ("nothing_to_add", None),
            Collected::Done(said) => ("done", Some(said.as_str())),
        };
        Self {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            branch,
            version,
            msgid,
            result,
            b4,
        }
    }

    /// The same, as one JSON text.
    pub fn json(&self) -> serde_json::Result<String> {
        document(self, true)
    }

    /// The same, as lines for a terminal or a pipe, with no newline after the last.
    pub fn text(&self) -> String {
        let head = format!("{}, review of v{}", self.branch, self.version);
        let mut lines = Vec::new();
        match (self.result, self.b4) {
            ("would_add", Some(listed)) => {
                lines.push(format!("{head}: b4 would add:"));
                lines.push(String::new());
                lines.extend(listed.lines().map(String::from));
                lines.push(String::new());
                lines.push(format!(
                    "To add them to the patches, run `loreroll trailers --apply {}`: b4 \
                     rewrites the commits of the branch.",
                    self.branch
                ));
            }
            ("nothing_to_add", _) => {
                lines.push(format!("{head}: b4 found no trailer to add."));
            }
            (_, Some(said)) => {
                lines.push(format!("{head}:"));
                lines.push(String::new());
                lines.extend(said.lines().map(String::from));
            }
            _ => {}
        }
        lines.join("\n")
    }
}

/// What the checker said of the patches of a series, as lines or as one JSON document.
#[derive(Serialize)]
pub struct Check<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// The branch the patches are on.
    pub branch: &'a str,
    /// The version of the series.
    pub version: u32,
    /// What b4 said, told apart from how b4 words it.
    pub checked: &'a Checks,
}

impl<'a> Check<'a> {
    /// What the checker said of the patches of the series.
    pub fn of(series: &'a Series, checked: &'a Checks) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            branch: &series.branch,
            version: series.cover.tracking.series.revision,
            checked,
        }
    }

    /// The same, as one JSON text.
    pub fn json(&self) -> serde_json::Result<String> {
        document(self, true)
    }

    /// The same, as lines for a terminal or a pipe, with no newline after the last. When b4
    /// said nothing of a patch, its words stand: they say why it could not check.
    pub fn text(&self) -> String {
        let head = format!("{}, v{}: ", self.branch, self.version);
        if let Some(complaint) = self.checked.complaint() {
            return format!("{head}b4 could not check the patches:\n\n{complaint}");
        }
        let mut lines: Vec<String> = Vec::new();
        for patch in &self.checked.patches {
            lines.push(format!(
                "  {} {} {}",
                mark(patch.verdict()),
                patch.commit,
                patch.subject
            ));
            for finding in &patch.findings {
                lines.push(format!("      {}", said_of(finding)));
            }
        }
        lines.push(String::new());
        lines.push(format!("  {}", came_out(self.checked.counted())));
        format!(
            "{head}what the checker said of {}\n{}",
            plural(self.checked.patches.len(), "patch", "patches"),
            lines.join("\n")
        )
    }
}

/// How a patch came out, as a mark.
pub(crate) fn mark(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Pass => "\u{2713}",
        Verdict::Warn => "!",
        Verdict::Fail => "\u{2717}",
    }
}

/// One finding as b4 writes it: the checker, where in the patch it is, and what it says.
pub(crate) fn said_of(finding: &Finding) -> String {
    let said = match (&finding.file, finding.line) {
        (Some(file), Some(line)) => format!("{file}:{line}: {}", finding.message),
        (Some(file), None) => format!("{file}: {}", finding.message),
        _ => finding.message.clone(),
    };
    if finding.checker.is_empty() {
        said
    } else {
        format!("{}: {said}", finding.checker)
    }
}

/// What the patches came to, from what b4 counted.
pub(crate) fn came_out(counted: Counted) -> String {
    let mut said = vec![plural(counted.passed, "patch passed", "patches passed")];
    if counted.warnings > 0 {
        said.push(plural(counted.warnings, "warning", "warnings"));
    }
    if counted.errors > 0 {
        said.push(plural(counted.errors, "error", "errors"));
    }
    said.join(", ")
}

/// Whom the cover letter of a series names, and what was done with it, as lines or as one JSON
/// document.
#[derive(Serialize)]
pub struct Cover<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// The branch the series is on.
    pub branch: &'a str,
    /// The version of the series.
    pub version: u32,
    /// Whom the letter names, as it goes out.
    pub recipients: Vec<Recipient>,
    /// What b4 says the letter wants before the series is sent.
    pub wants: Vec<&'static str>,
    /// What was done: `collect` when b4 collected into the letter, `edit` when it was opened
    /// in the editor.
    pub done: Vec<&'static str>,
    /// What b4 said of what it did, when it said something.
    pub b4: Option<String>,
    /// What has b4 collect into the letter, as it would run. `None` when the series is
    /// checked out in no work tree.
    pub collect: Option<ActionPlan>,
    /// What opens the letter in the editor, as it would run. `None` likewise.
    pub edit: Option<ActionStep>,
}

impl<'a> Cover<'a> {
    /// The letter of the series as it is, after `done` was done with it — `collect`, `edit`
    /// — of which b4 `said` what it said. The letter opens in the editor `editor` names.
    pub fn of(
        series: &'a Series,
        editor: &[String],
        done: Vec<&'static str>,
        said: Option<String>,
    ) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            branch: &series.branch,
            version: series.cover.tracking.series.revision,
            recipients: cover::recipients(series),
            wants: series.said.as_ref().map(letter_wants).unwrap_or_default(),
            done,
            b4: said,
            collect: cover::collect(series).ok(),
            edit: cover::edit(series, editor).ok(),
        }
    }

    /// The same, as one JSON text.
    pub fn json(&self) -> serde_json::Result<String> {
        document(self, true)
    }

    /// The same, as lines for a terminal or a pipe, with no newline after the last.
    pub fn text(&self) -> String {
        let head = format!("{}, v{}: the cover letter", self.branch, self.version);
        let mut lines: Vec<String> = Vec::new();
        if self.recipients.is_empty() {
            lines.push(format!("{head} names no one yet."));
        } else {
            lines.push(format!("{head} names, as it goes out:"));
            for recipient in &self.recipients {
                lines.push(format!("  {}: {}", named(recipient.tag), recipient.address));
            }
        }
        if !self.wants.is_empty() {
            lines.push(format!("b4 says it wants: {}.", self.wants.join(", ")));
        }
        if let Some(said) = &self.b4 {
            lines.push(String::new());
            lines.extend(said.lines().map(String::from));
        }
        if !self.done.contains(&"collect") && self.collect.is_some() {
            lines.push(format!(
                "To have b4 collect into the letter whom the patches name: `loreroll \
                 edit-cover --collect {}`.",
                self.branch
            ));
        }
        if !self.done.contains(&"edit") && self.edit.is_some() {
            lines.push(format!(
                "To open the letter in the editor: `loreroll edit-cover --edit {}`.",
                self.branch
            ));
        }
        lines.join("\n")
    }
}

/// How the letter addresses someone.
pub(crate) fn named(tag: Tag) -> &'static str {
    match tag {
        Tag::To => "To",
        Tag::Cc => "Cc",
    }
}

/// One message of the series as b4 wrote it to be looked over, whole.
#[derive(Serialize)]
pub struct Written<'a> {
    /// What it is about and whom it goes to.
    #[serde(flatten)]
    pub of: &'a send::Outgoing,
    /// The message as b4 wrote it, headers and all.
    pub text: String,
}

/// What would go out for a series, as lines or as one JSON document. Nothing of it sends.
#[derive(Serialize)]
pub struct Preview<'a> {
    schema_version: u16,
    engine_revision: u32,
    /// The branch the series is on.
    pub branch: &'a str,
    /// The version of the series.
    pub version: u32,
    /// Whether b4 signed them: `as_configured`, or `not` where it was told not to.
    pub sign: Sign,
    /// The messages in the order they go out.
    pub messages: Vec<Written<'a>>,
    /// The commands that would send them, for the person to run: loreroll runs none of them.
    pub commands: &'a send::Commands,
    /// What b4 said of writing them, on standard error.
    pub b4: &'a str,
}

impl<'a> Preview<'a> {
    /// What b4 wrote for the series, with `sign` saying whether it signed the messages.
    /// `Err` when one of them could not be read back.
    pub fn of(series: &'a Series, written: &'a send::Preview, sign: Sign) -> Result<Self, Error> {
        let mut messages = Vec::with_capacity(written.messages().len());
        for (at, of) in written.messages().iter().enumerate() {
            let text = written.text(at)?.ok_or_else(|| Error::Branch {
                branch: series.branch.clone(),
                message: format!("has no message number {at}"),
            })?;
            messages.push(Written { of, text });
        }
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            engine_revision: ENGINE_REVISION,
            branch: &series.branch,
            version: series.cover.tracking.series.revision,
            sign,
            messages,
            commands: written.commands(),
            b4: written.said(),
        })
    }

    /// The same, as one JSON text.
    pub fn json(&self) -> serde_json::Result<String> {
        document(self, true)
    }

    /// The same, as lines for a terminal or a pipe, with no newline after the last.
    pub fn text(&self) -> String {
        let commands = &self.commands;
        let room = commands.to_myself.len().max(commands.to_everyone.len());
        [
            self.listed(),
            String::new(),
            format!(
                "Nothing was sent: loreroll never sends. To send, run b4 yourself, in {}:",
                commands.cwd.display()
            ),
            format!("  {:<room$}  to you alone first", commands.to_myself),
            format!(
                "  {:<room$}  to everyone they are addressed to",
                commands.to_everyone
            ),
        ]
        .join("\n")
    }

    /// The messages as they would go out, each with whom it goes to.
    pub(crate) fn listed(&self) -> String {
        let unsigned = if self.sign == Sign::Not {
            ", not signed as asked"
        } else {
            ""
        };
        let mut lines = vec![format!(
            "{}, v{}: {} as they would go out{unsigned}",
            self.branch,
            self.version,
            plural(self.messages.len(), "message", "messages")
        )];
        for written in &self.messages {
            lines.push(format!("  {}  {}", written.of.name, written.of.subject));
            lines.push(format!("    to: {}", written.of.to.join(", ")));
            if !written.of.cc.is_empty() {
                lines.push(format!("    cc: {}", written.of.cc.join(", ")));
            }
        }
        lines.join("\n")
    }
}

/// A patch as the branch holds it.
#[derive(Serialize)]
pub struct Patch<'a> {
    pub commit: &'a str,
    pub subject: &'a str,
    /// Name and address, as `Name <address>`.
    pub author: &'a str,
    /// Author date as unix seconds.
    pub date: Option<i64>,
    pub files: Vec<&'a str>,
}

/// What was read of one series.
pub struct Read {
    /// The patches as the branch holds them, for a series whose review was not read: the
    /// review carries its own.
    patches: Vec<LocalPatch>,
    /// The version sent last, when one was.
    sent: Option<u32>,
    /// The review of that version, when it was read.
    review: Option<Review>,
    /// Why it could not be read, when it could not.
    unreviewed: Option<String>,
}

impl Read {
    /// A series with the review of the version it sent last.
    pub fn reviewed(review: Review) -> Self {
        Self {
            patches: Vec::new(),
            sent: Some(review.version),
            review: Some(review),
            unreviewed: None,
        }
    }

    /// A series without one. `sent` is the version sent last, when one was, and `why` why
    /// its review could not be read.
    pub fn unreviewed(patches: Vec<LocalPatch>, sent: Option<u32>, why: Option<String>) -> Self {
        Self {
            patches,
            sent,
            review: None,
            unreviewed: why,
        }
    }

    /// The patches as the branch holds them, oldest first.
    fn patches(&self) -> &[LocalPatch] {
        self.review
            .as_ref()
            .map_or(&self.patches, |review| &review.local)
    }
}

/// What b4 asks to be done to a series before it can be sent.
pub(crate) fn wants(info: &ShowInfo) -> Vec<&'static str> {
    let mut wants = Vec::new();
    if info.needs_editing {
        wants.push("cover letter to edit");
    }
    if info.needs_recipients {
        wants.push("recipients to collect");
    }
    if info.needs_auto_to_cc {
        wants.push("recipients to collect with --auto-to-cc");
    }
    if info.has_prerequisites {
        wants.push("prerequisite series to be merged first");
    }
    if info.needs_checking {
        wants.push("patch checks to run");
    }
    if info.needs_checking_deps {
        wants.push("dependencies to check");
    }
    if info.preflight_checks_failing {
        wants.push("patch checks failing");
    }
    wants
}

/// What b4 says the cover letter wants before the series is sent.
pub(crate) fn letter_wants(info: &ShowInfo) -> Vec<&'static str> {
    let mut wants = Vec::new();
    if info.needs_editing {
        wants.push("the letter to be edited");
    }
    if info.needs_recipients {
        wants.push("recipients to be named");
    }
    if info.needs_auto_to_cc {
        wants.push("recipients to be collected with --auto-to-cc");
    }
    wants
}

/// `1 patch`, `2 patches`.
pub(crate) fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use loreroll_core::checks::{Checked, Level};
    use loreroll_core::model::MsgId;
    use std::collections::BTreeMap;

    use super::*;

    fn patch(commit: &'static str, subject: &'static str) -> Patch<'static> {
        Patch {
            commit,
            subject,
            author: "Probe <probe@example.org>",
            date: Some(0),
            files: vec!["a.c"],
        }
    }

    fn found(branch: &'static str, patches: Vec<Patch<'static>>) -> Found<'static> {
        Found {
            branch,
            change_id: None,
            title: "probe: a series",
            revision: 3,
            patches,
            patches_known: true,
            elsewhere: false,
            dirty: false,
            b4: None,
            refused: None,
            sent: None,
            review: None,
            unreviewed: None,
            notice: None,
        }
    }

    #[test]
    fn the_status_is_json_in_this_shape() {
        let status = Status::new(
            Path::new("/home/probe/w"),
            Some("main"),
            vec![found(
                "b4/probe",
                vec![patch("0123456789abcdef", "probe: one")],
            )],
            vec![Unreadable {
                branch: "b4/damaged",
                reason: "the tracking is not JSON",
            }],
        );
        assert_eq!(
            status.json().expect("JSON"),
            r#"{
  "schema_version": 2,
  "engine_revision": 5,
  "root": "/home/probe/w",
  "current": "main",
  "series": [
    {
      "branch": "b4/probe",
      "change_id": null,
      "title": "probe: a series",
      "revision": 3,
      "patches": [
        {
          "commit": "0123456789abcdef",
          "subject": "probe: one",
          "author": "Probe <probe@example.org>",
          "date": 0,
          "files": [
            "a.c"
          ]
        }
      ],
      "patches_known": true,
      "elsewhere": false,
      "dirty": false,
      "b4": null,
      "refused": null,
      "sent": null,
      "review": null,
      "unreviewed": null,
      "notice": null
    }
  ],
  "unreadable": [
    {
      "branch": "b4/damaged",
      "reason": "the tracking is not JSON"
    }
  ]
}"#
        );
    }

    #[test]
    fn the_status_is_lines_that_say_what_each_series_comes_to() {
        let mut reviewed = found("b4/probe", vec![patch("0123456789abcdef", "probe: one")]);
        reviewed.sent = Some(2);
        reviewed.review = Some(ReviewReport {
            summary: Summary {
                version: 2,
                msgid: MsgId::new("cover-v2@example.org"),
                comments: 5,
                ticked: 1,
                outdated: 2,
                trailers: BTreeMap::from([
                    (String::from("Fixes"), 1),
                    (String::from("Reviewed-by"), 2),
                ]),
            },
            items: Vec::new(),
        });
        let mut unread = found("b4/other", vec![]);
        unread.sent = Some(1);
        unread.unreviewed = Some("the cover letter does not say where the thread of v1 is");
        let mut unknown = found("b4/quiet", vec![]);
        unknown.patches_known = false;
        unknown.refused =
            Some("`b4` works on a branch only in a work tree without uncommitted changes");
        let text = Status::new(
            Path::new("/home/probe/w"),
            Some("main"),
            vec![reviewed, unread, found("b4/new", vec![]), unknown],
            vec![],
        )
        .text();
        assert_eq!(
            text,
            concat!(
                "/home/probe/w on main\n",
                "b4/probe v3 1 patch\n",
                "  0123456 probe: one\n",
                "  review of v2: 5 comments, 1 ticked, 2 outdated, Fixes: 1, Reviewed-by: 2\n",
                "b4/other v3 0 patches\n",
                "  the review of v1 could not be read: the cover letter does not say where the ",
                "thread of v1 is\n",
                "b4/new v3 0 patches\n",
                "  not sent yet\n",
                "b4/quiet v3 patches not known\n",
                "  b4 said nothing: `b4` works on a branch only in a work tree without ",
                "uncommitted changes\n",
                "  not sent yet",
            )
        );
    }

    #[test]
    fn a_document_is_one_whatever_it_holds_and_carries_no_terminal_commands() {
        let said = String::from("a\u{1b}b\u{7f}c\u{9b}d\u{85}e\u{a0}f");
        let document = document(&said, false).expect("a document");
        assert_eq!(document, "\"a\\u001bb\\u007fc\\u009bd\\u0085e\u{a0}f\"");
        assert!(!document.contains(char::is_control));
        assert_eq!(
            serde_json::from_str::<String>(&document).expect("the document is one"),
            said
        );
    }

    #[test]
    fn the_checks_are_lines_and_a_document_that_say_what_the_checker_found() {
        let checked = Checks {
            patches: vec![
                Checked {
                    commit: String::from("1a2b3c4d5e6f"),
                    subject: String::from("probe: add a variable"),
                    findings: vec![Finding {
                        level: Level::Error,
                        checker: String::from("checkpatch"),
                        file: Some(String::from("a.c")),
                        line: Some(3),
                        message: String::from("ERROR: code indent should use tabs where possible"),
                    }],
                },
                Checked {
                    commit: String::from("fedcba987654"),
                    subject: String::from("probe: return it"),
                    findings: Vec::new(),
                },
            ],
            counted: Some(Counted {
                passed: 1,
                warnings: 0,
                errors: 1,
            }),
            said: String::new(),
        };
        let told = Check {
            schema_version: 1,
            engine_revision: 2,
            branch: "b4/probe",
            version: 2,
            checked: &checked,
        };

        assert_eq!(
            told.text(),
            concat!(
                "b4/probe, v2: what the checker said of 2 patches\n",
                "  ✗ 1a2b3c4d5e6f probe: add a variable\n",
                "      checkpatch: a.c:3: ERROR: code indent should use tabs where possible\n",
                "  ✓ fedcba987654 probe: return it\n",
                "\n",
                "  1 patch passed, 1 error",
            )
        );
        assert_eq!(
            told.json().expect("it is written"),
            concat!(
                "{\n",
                "  \"schema_version\": 1,\n",
                "  \"engine_revision\": 2,\n",
                "  \"branch\": \"b4/probe\",\n",
                "  \"version\": 2,\n",
                "  \"checked\": {\n",
                "    \"patches\": [\n",
                "      {\n",
                "        \"commit\": \"1a2b3c4d5e6f\",\n",
                "        \"subject\": \"probe: add a variable\",\n",
                "        \"findings\": [\n",
                "          {\n",
                "            \"level\": \"error\",\n",
                "            \"checker\": \"checkpatch\",\n",
                "            \"file\": \"a.c\",\n",
                "            \"line\": 3,\n",
                "            \"message\": \"ERROR: code indent should use tabs where possible\"\n",
                "          }\n",
                "        ]\n",
                "      },\n",
                "      {\n",
                "        \"commit\": \"fedcba987654\",\n",
                "        \"subject\": \"probe: return it\",\n",
                "        \"findings\": []\n",
                "      }\n",
                "    ],\n",
                "    \"counted\": {\n",
                "      \"passed\": 1,\n",
                "      \"warnings\": 0,\n",
                "      \"errors\": 1\n",
                "    },\n",
                "    \"said\": \"\"\n",
                "  }\n",
                "}",
            )
        );

        // When b4 said nothing of a patch, its words stand: they say why.
        let nothing = Checks::read("CRITICAL: Failed to find a series on the branch\n");
        let told = Check {
            schema_version: 1,
            engine_revision: 2,
            branch: "b4/x",
            version: 1,
            checked: &nothing,
        };
        assert_eq!(
            told.text(),
            "b4/x, v1: b4 could not check the patches:\n\nCRITICAL: Failed to find a series on the branch"
        );
    }

    #[test]
    fn the_cover_letter_is_told_of_by_whom_it_names_and_what_was_done() {
        let recipients = vec![
            Recipient {
                tag: Tag::To,
                address: String::from("Alice Maintainer <alice@example.org>"),
            },
            Recipient {
                tag: Tag::Cc,
                address: String::from("list-a@lists.example.org"),
            },
        ];
        let collect = ActionPlan {
            title: String::from("collect"),
            steps: Vec::new(),
        };
        let edit = ActionStep {
            argv: vec![String::from("b4"), String::from("prep")],
            stdin: None,
            cwd: Path::new("/w").to_path_buf(),
            env: BTreeMap::new(),
            risk: loreroll_core::model::Risk::ReadOnly,
            summary: String::from("opens the letter"),
        };
        let told = Cover {
            schema_version: 1,
            engine_revision: 2,
            branch: "b4/probe",
            version: 2,
            recipients,
            wants: vec!["recipients to be collected with --auto-to-cc"],
            done: Vec::new(),
            b4: None,
            collect: Some(collect),
            edit: Some(edit),
        };

        assert_eq!(
            told.text(),
            concat!(
                "b4/probe, v2: the cover letter names, as it goes out:\n",
                "  To: Alice Maintainer <alice@example.org>\n",
                "  Cc: list-a@lists.example.org\n",
                "b4 says it wants: recipients to be collected with --auto-to-cc.\n",
                "To have b4 collect into the letter whom the patches name: `loreroll ",
                "edit-cover --collect b4/probe`.\n",
                "To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.",
            )
        );
        let json = told.json().expect("it is written");
        assert!(
            json.contains(concat!(
                "\"recipients\": [\n",
                "    {\n",
                "      \"tag\": \"to\",\n",
                "      \"address\": \"Alice Maintainer <alice@example.org>\"\n",
                "    },\n"
            )),
            "{json}"
        );
        assert!(json.contains("\"done\": []"), "{json}");
        assert!(
            json.contains("\"collect\": {\n    \"title\": \"collect\""),
            "{json}"
        );
        assert!(
            json.contains("\"edit\": {\n    \"argv\": [\n      \"b4\",\n      \"prep\"\n    ]"),
            "{json}"
        );

        // What was done is said, with what b4 said of it, and not offered again.
        let told = Cover {
            wants: Vec::new(),
            done: vec!["collect"],
            b4: Some(String::from("Cover letter updated")),
            ..told
        };
        assert_eq!(
            told.text(),
            concat!(
                "b4/probe, v2: the cover letter names, as it goes out:\n",
                "  To: Alice Maintainer <alice@example.org>\n",
                "  Cc: list-a@lists.example.org\n",
                "\n",
                "Cover letter updated\n",
                "To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.",
            )
        );
        assert!(
            told.json()
                .expect("it is written")
                .contains("\"done\": [\n    \"collect\"\n  ]")
        );

        let nobody = Cover {
            recipients: Vec::new(),
            collect: None,
            edit: None,
            ..told
        };
        assert_eq!(
            nobody.text(),
            "b4/probe, v2: the cover letter names no one yet.\n\nCover letter updated"
        );
    }

    #[test]
    fn what_would_go_out_is_listed_with_whom_it_goes_to_and_nothing_in_it_sends() {
        let of = [
            send::Outgoing {
                name: String::from("0000-cover-letter.patch.eml"),
                subject: String::from("[PATCH v2 0/2] probe: a series"),
                to: vec![String::from("Alice Maintainer <alice@example.org>")],
                cc: Vec::new(),
            },
            send::Outgoing {
                name: String::from("0001-probe-add-a-variable.eml"),
                subject: String::from("[PATCH v2 1/2] probe: add a variable"),
                to: vec![String::from("Alice Maintainer <alice@example.org>")],
                cc: vec![
                    String::from("List A <list-a@lists.example.org>"),
                    String::from("Probe <probe@example.org>"),
                ],
            },
        ];
        let messages: Vec<Written> = of
            .iter()
            .zip(["From: Probe\n", "From: Probe\ndiff --git a/a.c\n"])
            .map(|(of, text)| Written {
                of,
                text: String::from(text),
            })
            .collect();
        let commands = send::Commands {
            cwd: std::path::PathBuf::from("/home/ada/linux"),
            to_myself: String::from("b4 send --reflect --no-sign"),
            to_everyone: String::from("b4 send --no-sign"),
        };
        let told = Preview {
            schema_version: SCHEMA_VERSION,
            engine_revision: 2,
            branch: "b4/probe",
            version: 2,
            sign: Sign::Not,
            messages,
            commands: &commands,
            b4: "DRYRUN: Would have sent 2 messages",
        };

        assert_eq!(
            told.listed(),
            concat!(
                "b4/probe, v2: 2 messages as they would go out, not signed as asked\n",
                "  0000-cover-letter.patch.eml  [PATCH v2 0/2] probe: a series\n",
                "    to: Alice Maintainer <alice@example.org>\n",
                "  0001-probe-add-a-variable.eml  [PATCH v2 1/2] probe: add a variable\n",
                "    to: Alice Maintainer <alice@example.org>\n",
                "    cc: List A <list-a@lists.example.org>, Probe <probe@example.org>",
            )
        );
        assert_eq!(
            told.text(),
            format!(
                concat!(
                    "{}\n\nNothing was sent: loreroll never sends. To send, run b4 yourself, in ",
                    "/home/ada/linux:\n  b4 send --reflect --no-sign  to you alone first\n  b4 send ",
                    "--no-sign            to everyone they are addressed to",
                ),
                told.listed()
            )
        );
        let json = told.json().expect("it is written");
        assert!(json.contains("\"sign\": \"not\""), "{json}");
        assert!(
            json.contains(concat!(
                "\"commands\": {\n",
                "    \"cwd\": \"/home/ada/linux\",\n",
                "    \"to_myself\": \"b4 send --reflect --no-sign\",\n",
                "    \"to_everyone\": \"b4 send --no-sign\"\n",
                "  }"
            )),
            "{json}"
        );
        assert!(
            json.contains(concat!(
                "    {\n",
                "      \"name\": \"0001-probe-add-a-variable.eml\",\n",
                "      \"subject\": \"[PATCH v2 1/2] probe: add a variable\",\n",
                "      \"to\": [\n",
                "        \"Alice Maintainer <alice@example.org>\"\n",
                "      ],\n",
                "      \"cc\": [\n",
                "        \"List A <list-a@lists.example.org>\",\n",
                "        \"Probe <probe@example.org>\"\n",
                "      ],\n",
                "      \"text\": \"From: Probe\\ndiff --git a/a.c\\n\"\n",
                "    }\n"
            )),
            "{json}"
        );
        assert!(
            json.contains("\"b4\": \"DRYRUN: Would have sent 2 messages\""),
            "{json}"
        );
    }
}
