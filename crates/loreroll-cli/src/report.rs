//! What `--json` prints.

use std::path::Path;

use serde::Serialize;

use loreroll_core::b4::{Collected, ShowInfo};
use loreroll_core::local::{LocalPatch, Series};
use loreroll_core::model::{AnchoredThread, MsgId};
use loreroll_core::review::{Review, Summary};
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
                    let mut said = vec![plural(review.comments, "comment", "comments")];
                    if review.ticked > 0 {
                        said.push(format!("{} ticked", review.ticked));
                    }
                    if review.outdated > 0 {
                        said.push(format!("{} outdated", review.outdated));
                    }
                    for (tag, of) in &review.trailers {
                        said.push(format!("{tag}: {of}"));
                    }
                    lines.push(format!(
                        "  review of v{}: {}",
                        review.version,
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
    pub review: Option<Summary>,
    pub unreviewed: Option<&'a str>,
    /// Why the thread the review was read from is not the archive's latest word, when it is
    /// not.
    pub notice: Option<&'a str>,
}

impl<'a> Found<'a> {
    /// The series with what was read of it. `root` is the work tree loreroll was started in.
    pub fn of(series: &'a Series, read: &'a Read, root: &Path) -> Self {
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
            review: read.review.as_ref().map(Review::summary),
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

/// `1 patch`, `2 patches`.
fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {many}")
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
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
  "schema_version": 1,
  "engine_revision": 2,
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
        reviewed.review = Some(Summary {
            version: 2,
            msgid: MsgId::new("cover-v2@example.org"),
            comments: 5,
            ticked: 1,
            outdated: 2,
            trailers: BTreeMap::from([
                (String::from("Fixes"), 1),
                (String::from("Reviewed-by"), 2),
            ]),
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
}
