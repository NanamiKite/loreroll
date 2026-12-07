//! What would go out for a series, and what makes it go out. b4 writes every message to have
//! it looked over first; what sends them is a step of the one risk that runs only where the
//! person can answer b4.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::Error;
use crate::b4::Refusal;
use crate::git::{Git, answered};
use crate::local::Series;
use crate::mail::display_name;
use crate::model::{ActionStep, Risk};

/// How long `b4 send` may take with a series: it formats every patch, and signs each message.
const SENDING: Duration = Duration::from_secs(30 * 60);

/// Whether b4 signs what it sends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sign {
    /// As the person has it configured. With no key to sign with, b4 sends nothing.
    #[default]
    AsConfigured,
    /// Not at all. b4 refuses to send without a key to sign with; this is for the person who
    /// has none, and is never put in for them.
    Not,
}

impl Sign {
    /// What `b4 send` is told of it.
    fn switches(self) -> &'static [&'static str] {
        match self {
            Self::AsConfigured => &[],
            Self::Not => &["--no-sign"],
        }
    }
}

/// Whom a series is sent to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whom {
    /// The person alone: b4's `--reflect`, to see that all arrives as it should.
    Myself,
    /// Everyone the series is addressed to.
    Everyone,
}

/// One message of the series as b4 wrote it to be looked over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outgoing {
    /// The file b4 wrote it in: its place in the series, a dash, and a slug of its subject.
    pub name: String,
    /// The subject, tags intact.
    pub subject: String,
    /// Whom it is to, as it names them: `Name <address>`.
    pub to: Vec<String>,
    /// Whom it copies, as it names them.
    pub cc: Vec<String>,
}

/// What b4 wrote instead of sending: every message of the series as it would go out, kept in
/// a directory of its own for as long as it is looked over, standing for the series as it
/// stood all the while b4 wrote.
#[derive(Debug)]
pub struct Preview {
    /// Kept so that the messages are there for as long as they are looked over.
    #[allow(dead_code)]
    kept: TempDir,
    /// Where b4 wrote them.
    out: PathBuf,
    messages: Vec<Outgoing>,
    /// What b4 said, on standard error.
    said: String,
    stood: Standing,
}

/// Has b4 write every message of the series as it would go out — the cover letter first, then
/// each patch — without sending anything, and without a tag or a commit made.
///
/// b4 writes out whichever branch the work tree has checked out, as the repository holds it
/// then, so the work tree is asked to have the branch checked out, at its tip and without
/// changes not committed, before b4 is asked and once it is done as well: what b4 wrote with
/// it otherwise is no preview of the series, whatever b4 came to, and nothing of it is kept.
/// `Err` then, and with b4's words when it refused: no key to sign with, where `sign` does
/// not say not to sign.
pub fn preview(git: &Git, series: &Series, sign: Sign) -> Result<Preview, Refusal> {
    let worktree = sending_from(series)?;
    let before = Standing::of(git, series)?;
    before.stands_now(git).map_err(Refusal::Other)?;
    let kept = tempfile::tempdir().map_err(|error| Error::Io {
        context: String::from("a place for the messages as they would go out"),
        source: error,
    })?;
    let out = kept.path().join("out");
    let Some(place) = out.to_str() else {
        return Err(Refusal::Other(format!(
            "{}: where the messages would be written is not text",
            out.display()
        )));
    };
    let asked: Vec<&str> = ["send", "-o", place]
        .iter()
        .copied()
        .chain(sign.switches().iter().copied())
        .collect();
    let said = answered("b4", &asked, None, worktree, git.environment(), SENDING);
    // The work tree first, whatever b4 came to: its words may be of another branch's series.
    let after = Standing::of(git, series).and_then(|after| {
        after.stands_now(git).map_err(Refusal::Other)?;
        Ok(after)
    });
    let stood = stood_while_writing(before, after)?;
    let said = said.map_err(Refusal::from)?;

    Ok(Preview {
        messages: written(&out)?,
        kept,
        out,
        said: said.stderr(),
        stood,
    })
}

/// What b4 wrote into `out`, in the order it goes out.
fn written(out: &Path) -> Result<Vec<Outgoing>, Error> {
    let context = String::from("reading the messages b4 wrote");
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(out).map_err(|error| Error::Io {
        context: context.clone(),
        source: error,
    })? {
        let entry = entry.map_err(|error| Error::Io {
            context: context.clone(),
            source: error,
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".eml") {
            names.push(name);
        }
    }
    names.sort();
    let mut messages: Vec<Outgoing> = Vec::with_capacity(names.len());
    for name in &names {
        let read = std::fs::read(out.join(name)).map_err(|error| Error::Io {
            context: context.clone(),
            source: error,
        })?;
        messages.push(read_message(name, &read));
    }
    Ok(messages)
}

/// The message in `bytes` as b4 wrote it: what it is about and whom it goes to. What is no
/// message says none of it.
fn read_message(name: &str, bytes: &[u8]) -> Outgoing {
    let mut read = Outgoing {
        name: name.to_string(),
        subject: String::new(),
        to: Vec::new(),
        cc: Vec::new(),
    };
    let Some(message) = MessageParser::new().parse(bytes) else {
        return read;
    };
    let named = |list: Option<mail_parser::AddressList<'_>>| {
        list.map(|list| list.mailboxes().map(display_name).collect())
            .unwrap_or_default()
    };
    read.subject = message.subject().unwrap_or_default().to_string();
    read.to = named(message.to());
    read.cc = named(message.cc());
    read
}

impl Preview {
    /// The messages in the order they go out.
    pub fn messages(&self) -> &[Outgoing] {
        &self.messages
    }

    /// One message as b4 wrote it, headers and all: `None` when there is no message number
    /// `at`. `Err` when it could not be read.
    pub fn text(&self, at: usize) -> Result<Option<String>, Error> {
        let Some(message) = self.messages.get(at) else {
            return Ok(None);
        };
        let read = std::fs::read(self.out.join(&message.name)).map_err(|error| Error::Io {
            context: format!("reading {}", message.name),
            source: error,
        })?;
        Ok(Some(String::from_utf8_lossy(&read).into_owned()))
    }

    /// What b4 said of it, on standard error.
    pub fn said(&self) -> &str {
        &self.said
    }

    /// Where the series stood all the while b4 wrote them: they stand for that one, in a work
    /// tree with its branch checked out, and nothing is sent once it stands otherwise.
    pub fn stood(&self) -> &Standing {
        &self.stood
    }
}

/// The step that sends the series, to `whom`: to the person alone, or to everyone it is
/// addressed to. b4 asks once more on the terminal before anything leaves, so the step runs
/// only with [`action::send`](crate::action::send).
pub fn step(series: &Series, whom: Whom, sign: Sign) -> Result<ActionStep, Refusal> {
    let worktree = sending_from(series)?;
    let mut argv: Vec<String> = ["b4", "send"].map(String::from).to_vec();
    if whom == Whom::Myself {
        argv.push(String::from("--reflect"));
    }
    argv.extend(sign.switches().iter().map(|switch| switch.to_string()));
    Ok(ActionStep {
        argv,
        stdin: None,
        cwd: worktree.to_path_buf(),
        env: BTreeMap::new(),
        risk: Risk::Send,
        summary: String::from(match whom {
            Whom::Myself => "b4 send --reflect: sends the series to you alone",
            Whom::Everyone => "b4 send: sends the series to everyone it is addressed to",
        }),
    })
}

/// The work tree b4 sends the series from: the one that has the branch, without changes not
/// committed.
fn sending_from(series: &Series) -> Result<&Path, Refusal> {
    if series.dirty {
        return Err(Refusal::Dirty);
    }
    series.worktree.as_deref().ok_or(Refusal::UncheckedOut)
}

/// Where a series stands: the commit its branch is at, and the work tree b4 sends it from. b4
/// sends the branch that work tree has checked out, as the repository holds it then, so
/// nothing is to go out that was not written out for the series standing so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    branch: String,
    /// `None` when the branch is in the repository no longer.
    tip: Option<String>,
    worktree: PathBuf,
}

impl Standing {
    /// Where `series` stands now. `Err` as [`preview`] and [`step`] refuse the series: no
    /// work tree has its branch, or that one has changes not committed.
    pub fn of(git: &Git, series: &Series) -> Result<Self, Refusal> {
        Ok(Self {
            branch: series.branch.clone(),
            worktree: sending_from(series)?.to_path_buf(),
            tip: git.tip_of(&series.branch)?,
        })
    }

    /// Whether the series stands so still, as b4 would send it: the branch at the same commit,
    /// that work tree with the branch checked out still and at that commit, and without
    /// changes not committed. The work tree is asked what it has checked out, and not only
    /// what the branch is at: one switched cleanly to another branch has that one go out,
    /// looked over by no one, and a detached HEAD is at the same commit on no branch.
    /// `Err` says what moved, or why it could not be told.
    pub fn stands(&self, git: &Git) -> Result<(), String> {
        match git.tip_of(&self.branch) {
            Ok(tip) if tip == self.tip => {}
            Ok(Some(_)) => {
                return Err(String::from(
                    "the series changed since b4 wrote the messages out",
                ));
            }
            Ok(None) => {
                return Err(format!(
                    "the branch `{}` is in the repository no longer",
                    self.branch
                ));
            }
            Err(error) => return Err(error.to_string()),
        }
        self.in_work_tree(git)
            .map_err(|otherwise| otherwise.since_written(&self.branch))
    }

    /// Whether the work tree stands so now, as b4 is asked to write the messages out and just
    /// done: b4 writes out whichever branch it has checked out, and what was written out
    /// elsewhere is no preview of the series.
    fn stands_now(&self, git: &Git) -> Result<(), String> {
        self.in_work_tree(git)
            .map_err(|otherwise| otherwise.now(&self.branch))
    }

    /// Whether the work tree is where the series stands: the branch checked out, `HEAD` at
    /// the commit the branch stood, and no change not committed.
    fn in_work_tree(&self, git: &Git) -> Result<(), Looked> {
        self.on_its_branch(git)?;
        self.at_its_tip(git)?;
        self.without_changes(git)
    }

    /// Whether the work tree has the branch checked out, and not another one, nor none.
    fn on_its_branch(&self, git: &Git) -> Result<(), Looked> {
        let on = format!("refs/heads/{}", self.branch);
        match git.head_ref(&self.worktree) {
            Ok(Some(head)) if head == on => Ok(()),
            Ok(Some(head)) => Err(Looked::Switched(Some(
                head.trim_start_matches("refs/heads/").to_string(),
            ))),
            Ok(None) => Err(Looked::Switched(None)),
            Err(error) => Err(Looked::Untold(error.to_string())),
        }
    }

    /// Whether `HEAD` in the work tree is at the commit the branch stood.
    fn at_its_tip(&self, git: &Git) -> Result<(), Looked> {
        match git.head_at(&self.worktree) {
            Ok(at) if at == self.tip => Ok(()),
            Ok(_) => Err(Looked::Elsewhere),
            Err(error) => Err(Looked::Untold(error.to_string())),
        }
    }

    /// Whether the work tree has no change to a tracked file that is not committed.
    fn without_changes(&self, git: &Git) -> Result<(), Looked> {
        match git.dirty(&self.worktree) {
            Ok(false) => Ok(()),
            Ok(true) => Err(Looked::Dirty),
            Err(error) => Err(Looked::Untold(error.to_string())),
        }
    }
}

/// How a work tree comes to differ from the one a series's messages were written out in, or
/// why that could not be told.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Looked {
    /// Another branch is checked out, or none: `None` when `HEAD` is detached.
    Switched(Option<String>),
    /// `HEAD` is at another commit than the branch stood.
    Elsewhere,
    /// A change to a tracked file is not committed.
    Dirty,
    /// Why it could not be told.
    Untold(String),
}

impl Looked {
    /// In words, of a series looked at once more after b4 wrote its messages out.
    fn since_written(&self, branch: &str) -> String {
        match self {
            Self::Switched(Some(other)) => format!(
                "the work tree has `{other}` checked out since b4 wrote the messages out, and not `{branch}`"
            ),
            Self::Switched(None) => String::from(
                "the work tree has no branch checked out since b4 wrote the messages out: HEAD is detached",
            ),
            Self::Elsewhere => format!(
                "the work tree is not at the commit of `{branch}` b4 wrote the messages out for"
            ),
            Self::Dirty => format!(
                "the work tree of `{branch}` has changes not committed since b4 wrote the messages out"
            ),
            Self::Untold(why) => why.clone(),
        }
    }

    /// In words, of a series looked at before b4 is asked to write its messages out, or just
    /// after it is done.
    fn now(&self, branch: &str) -> String {
        match self {
            Self::Switched(Some(other)) => {
                format!("the work tree has `{other}` checked out, and not `{branch}`")
            }
            Self::Switched(None) => {
                String::from("the work tree has no branch checked out: HEAD is detached")
            }
            Self::Elsewhere => format!("the work tree is not at the commit of `{branch}`"),
            Self::Dirty => format!("the work tree of `{branch}` has changes not committed"),
            Self::Untold(why) => why.clone(),
        }
    }
}

/// Where the series stood while b4 wrote its messages out: `before` b4 was asked, and what
/// it comes to `after` b4 is done, which is to be the one standing. b4 takes a while, and a
/// series that moved meanwhile was written out as no one series stands.
fn stood_while_writing(
    before: Standing,
    after: Result<Standing, Refusal>,
) -> Result<Standing, Refusal> {
    match after {
        Ok(after) if after == before => Ok(after),
        Ok(_) => Err(Refusal::Other(String::from(
            "the series changed while b4 wrote the messages out: they are looked over as no \
             one series stands, and nothing was sent",
        ))),
        Err(refused) => Err(refused),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// The first patch of a series as b4 writes it to a directory.
    const PATCH: &str = "From: Probe <probe@example.org>
Date: Mon, 07 Dec 2026 03:19:53 +0000
Subject: [PATCH v2 1/2] probe: add a variable
Message-Id: <20261207-probe-v2-1-f9593a93370a@example.org>
To: Alice Maintainer <alice@example.org>, Rev <rev@example.org>,
 Bob Maintainer <bob@example.org>
Cc: List A <list-a@lists.example.org>
X-Mailer: b4 0.14.3

---
 a.c | 1 +
";

    #[test]
    fn a_message_is_read_for_what_it_is_about_and_whom_it_goes_to() {
        let read = read_message("0001-probe-add-a-variable.eml", PATCH.as_bytes());

        assert_eq!(
            read,
            Outgoing {
                name: String::from("0001-probe-add-a-variable.eml"),
                subject: String::from("[PATCH v2 1/2] probe: add a variable"),
                to: vec![
                    String::from("Alice Maintainer <alice@example.org>"),
                    String::from("Rev <rev@example.org>"),
                    String::from("Bob Maintainer <bob@example.org>"),
                ],
                cc: vec![String::from("List A <list-a@lists.example.org>")],
            }
        );
        assert_eq!(
            serde_json::to_string(&read).expect("it is written"),
            concat!(
                r#"{"name":"0001-probe-add-a-variable.eml","subject":"[PATCH v2 1/2] probe: add a variable","#,
                r#""to":["Alice Maintainer <alice@example.org>","Rev <rev@example.org>","Bob Maintainer <bob@example.org>"],"#,
                r#""cc":["List A <list-a@lists.example.org>"]}"#,
            )
        );
    }

    #[test]
    fn a_file_that_is_no_message_is_read_as_saying_nothing() {
        let read = read_message("0000-nothing.eml", b"not a message at all\n");

        assert_eq!(
            read,
            Outgoing {
                name: String::from("0000-nothing.eml"),
                subject: String::new(),
                to: Vec::new(),
                cc: Vec::new(),
            }
        );
    }

    #[test]
    fn signing_is_told_off_only_when_the_person_says_so() {
        assert_eq!(Sign::default(), Sign::AsConfigured);
        assert!(Sign::AsConfigured.switches().is_empty());
        assert_eq!(Sign::Not.switches(), ["--no-sign"]);
        assert_eq!(
            serde_json::to_string(&Whom::Myself).expect("it is written"),
            r#""myself""#
        );
    }

    #[test]
    fn a_series_that_moved_while_b4_wrote_its_messages_out_stands_nowhere() {
        let standing = |tip: &str| Standing {
            branch: String::from("b4/probe"),
            tip: Some(tip.to_string()),
            worktree: PathBuf::from("/repo"),
        };

        assert!(matches!(
            stood_while_writing(standing("a"), Ok(standing("a"))),
            Ok(stood) if stood == standing("a")
        ));
        assert!(matches!(
            stood_while_writing(standing("a"), Ok(standing("b"))),
            Err(Refusal::Other(why)) if why.starts_with("the series changed while b4 wrote the messages out")
        ));
        assert!(matches!(
            stood_while_writing(standing("a"), Err(Refusal::Dirty)),
            Err(Refusal::Dirty)
        ));
    }
}
