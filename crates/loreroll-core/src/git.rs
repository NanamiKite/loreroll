//! `git` as the one who knows the repository: asked with arguments, never through a shell,
//! and answered in bytes.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::model::DiffFile;

/// How long `git` may take with one question. Nothing asked of it here waits for a person
/// or for the network.
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);
/// How far back a cover letter is looked for, as far as b4 looks.
const MEMORY: &str = "1.year";
/// The line b4 ends the message of a cover letter commit with; its tracking follows.
pub const TRACKING: &str = "--- b4-submit-tracking ---";

/// A work tree of a repository, with the environment `git` and `b4` are given there.
#[derive(Debug, Clone)]
pub struct Git {
    root: PathBuf,
    env: BTreeMap<OsString, OsString>,
}

impl Git {
    /// The repository whose work tree holds `dir`. `Err` when none does, or `git` cannot say.
    pub fn at(dir: &Path) -> Result<Self, Error> {
        let mut git = Self {
            root: dir.to_path_buf(),
            env: BTreeMap::new(),
        };
        git.root = PathBuf::from(path(git.output(&["rev-parse", "--show-toplevel"])?));
        Ok(git)
    }

    /// The top level of the work tree, where every command runs.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The same repository, with a variable added to the environment of every command.
    pub fn setting(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    /// What every command run for this repository finds in its environment beyond what the
    /// process has: what was set with [`Git::setting`]. A step run for it with
    /// [`action::execute`](crate::action::execute) is given the same.
    pub fn environment(&self) -> &BTreeMap<OsString, OsString> {
        &self.env
    }

    /// The address git is configured with for the person who commits here. `None` when it
    /// is configured with none.
    pub fn user_email(&self) -> Result<Option<String>, Error> {
        // An unset variable is no answer, with status 1.
        match self.output(&["config", "--get", "user.email"]) {
            Ok(address) => Ok(match text(address).trim() {
                "" => None,
                address => Some(address.to_string()),
            }),
            Err(Error::Command {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The cover letter of `branch`: the newest commit on it that carries b4's tracking, as
    /// far back as b4 looks and committed by the person whose series it is. `None` when the
    /// branch is not one b4 prep manages.
    pub fn cover_of(&self, branch: &str) -> Result<Option<Cover>, Error> {
        let asked: Vec<String> = ["log", "--max-count=1", "--format=%H"]
            .iter()
            .map(|arg| arg.to_string())
            .chain(self.tracking()?)
            // A branch is named after the options: whatever it is called is not read as one.
            .chain(["--end-of-options".to_string(), branch.to_string()])
            .collect();
        let asked: Vec<&str> = asked.iter().map(String::as_str).collect();
        let found = text(self.output(&asked)?);
        let Some(commit) = found.lines().next() else {
            return Ok(None);
        };
        self.cover(commit.trim())
            .map(Some)
            .map_err(|damage| Error::Branch {
                branch: branch.into(),
                message: damage.to_string(),
            })
    }

    /// The commits to look for b4's tracking in: those of the last year, by the person whose
    /// series it is.
    fn tracking(&self) -> Result<Vec<String>, Error> {
        let committer = self.user_email()?;
        Ok(["--since", MEMORY, "-F", "--grep", TRACKING]
            .iter()
            .map(|arg| arg.to_string())
            // b4 passes by a cover letter that wandered into the history from someone else's
            // series, by looking for its own committer.
            .chain(
                committer
                    .iter()
                    .flat_map(|email| ["--committer".to_string(), email.clone()]),
            )
            .collect())
    }

    /// The cover letter kept on `commit`.
    pub fn cover(&self, commit: &str) -> Result<Cover, CoverDamage> {
        let message = text(
            self.output(&["show", "-s", "--format=%P%x00%B", commit])
                .map_err(CoverDamage::NotRead)?,
        );
        Cover::read(commit, &message)
    }

    /// The letter of the cover commit as b4 edits it: the message down to its tracking, with
    /// the notes b4 shows while it is edited in it.
    pub(crate) fn letter(&self, commit: &str) -> Result<String, Error> {
        let message = text(self.output(&["show", "-s", "--format=%B", commit])?);
        Ok(message
            .split_once(TRACKING)
            .map_or(message.as_str(), |(letter, _)| letter)
            .to_string())
    }

    /// The commits of `range`, oldest first.
    pub fn commits(&self, range: &str) -> Result<Vec<Commit>, Error> {
        let asked = self.output(&[
            "log",
            "--reverse",
            "--format=%H%x00%P%x00%an <%ae>%x00%aI%x00%at%x00%s",
            "--end-of-options",
            range,
        ])?;
        text(asked)
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let fields: Vec<&str> = line.split('\0').collect();
                let [id, parents, author, date, seconds, subject] = fields[..] else {
                    return Err(Error::Branch {
                        branch: range.into(),
                        message: format!("git described a commit as {line:?}"),
                    });
                };
                Ok(Commit {
                    id: id.to_string(),
                    parents: parents
                        .split(' ')
                        .filter(|parent| !parent.is_empty())
                        .map(str::to_string)
                        .collect(),
                    author: author.to_string(),
                    date: date.to_string(),
                    seconds: seconds.parse().unwrap_or(0),
                    subject: subject.to_string(),
                })
            })
            .collect()
    }

    /// The branch checked out in this work tree. `None` when HEAD is detached.
    pub(crate) fn current_branch(&self) -> Result<Option<String>, Error> {
        // A detached HEAD is no branch, with status 1.
        match self.output(&["symbolic-ref", "--quiet", "--short", "HEAD"]) {
            Ok(branch) => Ok(Some(text(branch).trim_end().to_string())),
            Err(Error::Command {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The commit the branch `branch` is at in the repository, as it holds it now. `None`
    /// when there is no such branch.
    pub fn tip_of(&self, branch: &str) -> Result<Option<String>, Error> {
        let at = format!("refs/heads/{branch}");
        // Asked of a branch that is not there, git says nothing and ends with 1.
        match self.output(&["rev-parse", "--verify", "--quiet", &at, "--"]) {
            Ok(tip) => Ok(Some(text(tip).trim_end().to_string())),
            Err(Error::Command {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The branches of the repository.
    pub(crate) fn branches(&self) -> Result<Vec<Branch>, Error> {
        const ASKED: &str = "git for-each-ref --format=%(refname)%00%(objectname)%00%(committerdate:unix) refs/heads/";
        let asked = self.output(&[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(committerdate:unix)",
            "refs/heads/",
        ])?;
        text(asked)
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let fields: Vec<&str> = line.split('\0').collect();
                let [name, tip, committed] = fields[..] else {
                    return Err(self.odd(ASKED, line));
                };
                Ok(Branch {
                    name: name.trim_start_matches("refs/heads/").to_string(),
                    tip: tip.to_string(),
                    committed: committed.parse().unwrap_or(0),
                })
            })
            .collect()
    }

    /// The work trees of the repository, each with the branch it has checked out.
    pub(crate) fn worktrees(&self) -> Result<Vec<(PathBuf, Option<String>)>, Error> {
        let asked = self.output(&["worktree", "list", "--porcelain"])?;
        let mut worktrees = Vec::new();
        let mut at = None;
        for line in text(asked).lines() {
            if let Some(path) = line.strip_prefix("worktree ") {
                at = Some(PathBuf::from(path));
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                worktrees.push((at.take().unwrap_or_default(), Some(branch.to_string())));
            } else if line == "detached" {
                worktrees.push((at.take().unwrap_or_default(), None));
            }
        }
        Ok(worktrees)
    }

    /// Whether the work tree at `dir` has changes to tracked files that were not committed.
    /// It is the first thing b4 asks before it reads a branch.
    pub(crate) fn dirty(&self, dir: &Path) -> Result<bool, Error> {
        run(
            "git",
            &["status", "--porcelain=v1", "--untracked-files=no"],
            dir,
            &self.env,
            PATIENCE,
        )
        .map(|asked| !asked.is_empty())
    }

    /// The ref HEAD of the work tree at `dir` points at, as git names it: `None` when HEAD
    /// is detached there.
    pub(crate) fn head_ref(&self, dir: &Path) -> Result<Option<String>, Error> {
        // A detached HEAD is no symbolic ref, with status 1.
        match run(
            "git",
            &["symbolic-ref", "--quiet", "HEAD"],
            dir,
            &self.env,
            PATIENCE,
        ) {
            Ok(said) => Ok(Some(text(said).trim_end().to_string())),
            Err(Error::Command {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The commit HEAD of the work tree at `dir` is at. `None` when it is at none: the
    /// branch there has no commit yet.
    pub(crate) fn head_at(&self, dir: &Path) -> Result<Option<String>, Error> {
        // Asked of a HEAD that is no commit, git says nothing and ends with 1.
        match run(
            "git",
            &["rev-parse", "--verify", "--quiet", "HEAD", "--"],
            dir,
            &self.env,
            PATIENCE,
        ) {
            Ok(said) => Ok(Some(text(said).trim_end().to_string())),
            Err(Error::Command {
                status: Some(1), ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The branches that have a commit carrying b4's tracking in the last year of their
    /// history: the ones b4 may manage.
    pub(crate) fn managed(&self) -> Result<Vec<String>, Error> {
        let asked: Vec<String> = ["log", "--branches", "--format=%H"]
            .iter()
            .map(|arg| arg.to_string())
            .chain(self.tracking()?)
            .collect();
        let asked: Vec<&str> = asked.iter().map(String::as_str).collect();
        let covers = text(self.output(&asked)?);
        let mut managed = Vec::new();
        for cover in covers.lines().filter(|line| !line.is_empty()) {
            let contains = format!("--contains={cover}");
            let asked = self.output(&[
                "for-each-ref",
                "--format=%(refname)",
                &contains,
                "refs/heads/",
            ])?;
            managed.extend(
                text(asked)
                    .lines()
                    .filter_map(|name| name.strip_prefix("refs/heads/").map(str::to_string)),
            );
        }
        managed.sort();
        managed.dedup();
        Ok(managed)
    }

    /// How b4 keeps the cover letter of `branch`: `commit`, `tip-commit` or
    /// `branch-description`. What is configured nowhere is the first.
    pub(crate) fn cover_strategy(&self, branch: &str) -> Result<String, Error> {
        let by_branch = format!("branch.{branch}.b4-prep-cover-strategy");
        for asked in [by_branch.as_str(), "b4.prep-cover-strategy"] {
            match self.output(&["config", "--get", asked]) {
                Ok(strategy) => return Ok(text(strategy).trim_end().to_string()),
                // A variable set nowhere is no answer, with status 1.
                Err(Error::Command {
                    status: Some(1), ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(String::from("commit"))
    }

    /// The tags under `sent/`, which b4 makes for a version once it is sent.
    pub(crate) fn sent_tags(&self) -> Result<Vec<SentTag>, Error> {
        const ASKED: &str = "git for-each-ref --format=… refs/tags/sent/";
        let asked = self.output(&[
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(*objectname)%00%(objectname)",
            "refs/tags/sent/",
        ])?;
        text(asked)
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| {
                let fields: Vec<&str> = line.split('\0').collect();
                let [name, kind, tagged, object] = fields[..] else {
                    return Err(self.odd(ASKED, line));
                };
                let name = name.trim_start_matches("refs/tags/").to_string();
                // An annotated tag carries the cover letter as sent; a light one carries
                // nothing.
                let letter = if kind == "tag" {
                    let asked = self.output(&["cat-file", "-p", &format!("refs/tags/{name}")])?;
                    text(asked)
                        .split_once("\n\n")
                        .map_or(Vec::new(), |(_, letter)| {
                            letter.lines().map(str::to_string).collect()
                        })
                } else {
                    Vec::new()
                };
                Ok(SentTag {
                    name,
                    commit: if tagged.is_empty() { object } else { tagged }.to_string(),
                    letter,
                })
            })
            .collect()
    }

    /// What a command answered that is no answer git gives.
    fn odd(&self, asked: &'static str, line: &str) -> Error {
        Error::Command {
            command: asked.to_string(),
            dir: self.root.display().to_string(),
            status: None,
            message: format!("a line reads {line:?}"),
        }
    }

    /// The commit as `git show --root` writes it: its message, a zero byte, then its diff.
    pub(crate) fn shown(&self, commit: &str) -> Result<Vec<u8>, Error> {
        self.output(&[
            "show",
            "--root",
            "--no-notes",
            "--no-color",
            "--format=%B%x00",
            commit,
        ])
    }

    /// The patch-id of the changes of `files`, as `git patch-id --stable` computes it from
    /// the diff they make. `None` when they change nothing.
    pub(crate) fn patch_id(&self, files: &[DiffFile]) -> Result<Option<String>, Error> {
        let diff = crate::diff::as_diff(files);
        let said = feed(
            "git",
            &["patch-id", "--stable"],
            Some(diff.as_bytes()),
            &self.root,
            &self.env,
            PATIENCE,
        )?;
        Ok(text(said)
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next().map(str::to_string)))
    }

    /// `git` with these arguments, and what it wrote to standard output.
    fn output(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        run("git", args, &self.root, &self.env, PATIENCE)
    }
}

/// A local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Branch {
    pub(crate) name: String,
    pub(crate) tip: String,
    /// When the tip was committed, as unix seconds.
    pub(crate) committed: u64,
}

/// A tag b4 made for a version of a series that was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SentTag {
    /// As `sent/20261207-probe-dfecd3601f64-v1`.
    pub(crate) name: String,
    /// The commit the tag points at.
    pub(crate) commit: String,
    /// The cover letter as sent, for a tag that carries it.
    pub(crate) letter: Vec<String>,
}

/// One commit of a series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    /// Name and address, as `Name <address>`.
    pub author: String,
    /// Author date in git's strict ISO 8601.
    pub date: String,
    /// Author date as unix seconds.
    pub seconds: i64,
    pub subject: String,
}

/// The cover letter of a series, as b4 keeps it on the branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cover {
    /// The commit whose message the letter is.
    pub commit: String,
    /// The commit the cover letter stands on. It is the base of the series where the letter
    /// is the first commit of it.
    pub parent: Option<String>,
    /// The letter as it goes out, its title first: without the notes b4 shows while it is
    /// edited, and without the tracking.
    pub lines: Vec<String>,
    pub tracking: Tracking,
}

/// What b4 writes under the cover letter, in the commit message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracking {
    #[serde(default)]
    pub series: TrackedSeries,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct TrackedSeries {
    /// The version being worked on: 1 until the series is sent, then one more than the last
    /// version sent.
    pub revision: u32,
    pub change_id: Option<String>,
    pub prefixes: Vec<String>,
    /// The branch the series was made against, when b4 knew it.
    pub base_branch: Option<String>,
    /// The Message-IDs of the cover letters sent, by version.
    pub history: BTreeMap<String, Vec<String>>,
}

/// Why a commit that carries the tracking is no cover letter b4 can work with.
#[derive(Debug, thiserror::Error)]
pub enum CoverDamage {
    #[error("the commit could not be read: {0}")]
    NotRead(#[source] Error),
    #[error("the commit carries b4's tracking marker with nothing after it")]
    NoTracking,
    #[error("b4's tracking is not JSON: {0}")]
    Tracking(#[source] serde_json::Error),
}

impl Cover {
    fn read(commit: &str, message: &str) -> Result<Self, CoverDamage> {
        let (parent, message) =
            message
                .split_once('\0')
                .map_or((None, message), |(parents, message)| {
                    (
                        parents.split(' ').find(|parent| !parent.is_empty()),
                        message,
                    )
                });
        let (letter, after) = message
            .split_once(TRACKING)
            .ok_or(CoverDamage::NoTracking)?;
        let tracking = after
            .split_once('{')
            .map(|(_, json)| format!("{{{json}"))
            .ok_or(CoverDamage::NoTracking)?;
        Ok(Self {
            commit: commit.to_string(),
            parent: parent.map(str::to_string),
            lines: outgoing(letter),
            tracking: serde_json::from_str(&tracking).map_err(CoverDamage::Tracking)?,
        })
    }
}

/// The letter as it goes out. Lines starting with `#` are the notes b4 shows while the letter
/// is edited; a header written as `>#` is a header.
fn outgoing(letter: &str) -> Vec<String> {
    // The notes go first: a header is still written as `>#` while they are there.
    let unnoted = letter
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            line.strip_prefix('>')
                .filter(|rest| rest.starts_with('#'))
                .unwrap_or(line)
        });
    let mut lines: Vec<&str> = unnoted.collect();
    // Where the notes stood there is nothing left to separate: one blank line between two
    // paragraphs is what goes out.
    lines.dedup_by(|below, above| below.trim().is_empty() && above.trim().is_empty());
    let first = lines
        .iter()
        .take_while(|line| line.trim().is_empty())
        .count();
    let last = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(first, |at| at + 1);
    lines[first..last]
        .iter()
        .map(|line| line.to_string())
        .collect()
}

/// The path a program wrote, without the end of its line. On Unix a path is whatever bytes
/// name a file: one that is not UTF-8 is still where something is.
#[cfg(unix)]
fn path(mut written: Vec<u8>) -> OsString {
    while matches!(written.last(), Some(b'\n' | b'\r')) {
        written.pop();
    }
    OsString::from_vec(written)
}

#[cfg(not(unix))]
fn path(written: Vec<u8>) -> OsString {
    OsString::from(String::from_utf8_lossy(&written).trim_end_matches(['\r', '\n']))
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// The same, of bytes that are not given up.
fn text_of(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Runs the program with its arguments in `dir` — no shell in between — and returns what it
/// wrote to standard output. It is given nothing to read, and is ended when it runs for
/// longer than `patience`. Whatever it complained about on standard error is in the error.
pub(crate) fn run(
    program: &str,
    args: &[&str],
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
    patience: Duration,
) -> Result<Vec<u8>, Error> {
    feed(program, args, None, dir, env, patience)
}

/// The same, given `input` to read from standard input.
pub(crate) fn feed(
    program: &str,
    args: &[&str],
    input: Option<&[u8]>,
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
    patience: Duration,
) -> Result<Vec<u8>, Error> {
    answered(program, args, input, dir, env, patience).map(|said| said.out)
}

/// The same as [`feed`], coming back with all the program said on both its outputs. A
/// program that ended with anything but 0 is an error saying what it complained about.
pub(crate) fn answered(
    program: &str,
    args: &[&str],
    input: Option<&[u8]>,
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
    patience: Duration,
) -> Result<Said, Error> {
    let said = said(program, args, input, dir, env, patience)?;
    if said.status == Some(0) {
        Ok(said)
    } else {
        Err(Error::Command {
            command: format!("{program} {}", args.join(" ")),
            dir: dir.display().to_string(),
            status: said.status,
            message: format!("{}: {}", ended(said.status), tail(&said.stderr())),
        })
    }
}

/// What a program said before it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    /// The status it exited with; `None` when a signal ended it.
    pub status: Option<i32>,
    /// Its standard output.
    pub out: Vec<u8>,
    /// Its standard error.
    pub err: Vec<u8>,
}

impl Said {
    /// Its standard output as text.
    pub fn stdout(&self) -> String {
        text_of(&self.out)
    }

    /// Its standard error as text.
    pub fn stderr(&self) -> String {
        text_of(&self.err)
    }
}

/// Runs the program with its arguments in `dir` — no shell in between — and comes back with
/// all it said and how it ended. It is given `input` to read, when there is any, and is ended
/// when it runs for longer than `patience`. `Err` only when it could not be run or waited for:
/// a program that failed is one that said why.
pub(crate) fn said(
    program: &str,
    args: &[&str],
    input: Option<&[u8]>,
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
    patience: Duration,
) -> Result<Said, Error> {
    let refused = |message: String| refusal(program, args, dir, message);
    let mut command = started(program, args, dir, env);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // The program and whatever it starts are a process group of their own: ended for running
    // too long, they are ended together, or what it left behind keeps the pipes open.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .spawn()
        .map_err(|error| refused(format!("could not be run: {error}")))?;
    if let Some(input) = input.map(<[u8]>::to_vec)
        && let Some(mut stdin) = child.stdin.take()
    {
        // Written from a thread of its own: a program that answers while it reads must not
        // wait for its answer to be read.
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    // Both pipes are read as they fill, or a full one keeps the program from ending.
    let (out, err) = (
        Written::read(child.stdout.take()),
        Written::read(child.stderr.take()),
    );
    let deadline = Instant::now() + patience;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                end(&mut child);
                // What it said is not lost with it: a program ended for running too long was
                // doing something, and what it said tells how far it had come.
                let said = Said {
                    status: None,
                    ..said_by(&out, &err, Instant::now() + GRACE)
                };
                let mut had_said = tail(&said.stderr());
                if had_said.is_empty() {
                    had_said = tail(&said.stdout());
                }
                let had_said = if had_said.is_empty() {
                    String::new()
                } else {
                    format!(": {had_said}")
                };
                return Err(refused(format!(
                    "was ended after {} s{had_said}",
                    patience.as_secs()
                )));
            }
            Err(error) => return Err(refused(format!("could not be waited for: {error}"))),
        }
    };
    // The pipes come to their ends when the program does. Something it left behind may hold
    // them open: what was read is taken without waiting for that.
    Ok(Said {
        status: status.code(),
        ..said_by(&out, &err, deadline.min(Instant::now() + GRACE))
    })
}

/// The program as loreroll starts one: in `dir`, with nothing around it naming another
/// repository, and with `env` added to what the process has.
fn started(
    program: &str,
    args: &[&str],
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        // Nothing here may stop to ask the person at the terminal, or wait on the network.
        .env("GIT_TERMINAL_PROMPT", "0")
        // A status asked in passing must not take the index lock from under the person's
        // own git.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_PAGER", "cat")
        // A hook or a rebase names its repository in these; the one asked about is the one
        // around `dir`.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .envs(env);
    command
}

/// Why a program could not be run, in the shape every refusal of one has.
fn refusal(program: &str, args: &[&str], dir: &Path, message: String) -> Error {
    Error::Command {
        command: format!("{program} {}", args.join(" ")),
        dir: dir.display().to_string(),
        status: None,
        message,
    }
}

/// Runs the program where the person sees it, with the terminal of whoever calls: for a
/// program that talks to them, an editor. It reads what the person answers on `stdin`, the
/// terminal as the caller has it. It is of the caller's own process group, so that the shell
/// that runs the caller sees one job, and gives it the keyboard back when it is continued.
/// It is waited for as long as it runs: none but the person is kept waiting. `Err` only when
/// it could not be run or waited for. What comes back is its exit code, and `None` when a
/// signal ended it.
pub(crate) fn in_person(
    program: &str,
    args: &[&str],
    dir: &Path,
    env: &BTreeMap<OsString, OsString>,
    stdin: Stdio,
) -> Result<Option<i32>, Error> {
    let mut child = started(program, args, dir, env)
        .stdin(stdin)
        .spawn()
        .map_err(|error| refusal(program, args, dir, format!("could not be run: {error}")))?;
    let status = child.wait().map_err(|error| {
        refusal(
            program,
            args,
            dir,
            format!("could not be waited for: {error}"),
        )
    })?;
    Ok(status.code())
}

/// How long what a program wrote is waited for once it ended.
const GRACE: Duration = Duration::from_secs(2);

/// Ends the program and, with it, whatever it started.
fn end(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What the program said by `until`. The pipes are waited for to come to their ends for that
/// long, and what was read by then is taken: waiting longer would be waiting for something
/// the program left behind that holds them open.
fn said_by(out: &Written, err: &Written, until: Instant) -> Said {
    while !(out.at_end() && err.at_end()) && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    Said {
        status: None,
        out: out.so_far(),
        err: err.so_far(),
    }
}

/// What a program wrote to one of its pipes, as it wrote it.
struct Written {
    bytes: Arc<Mutex<Vec<u8>>>,
    /// The pipe is at its end.
    at_end: Arc<AtomicBool>,
}

impl Written {
    fn read(pipe: Option<impl Read + Send + 'static>) -> Self {
        let written = Self {
            bytes: Arc::new(Mutex::new(Vec::new())),
            at_end: Arc::new(AtomicBool::new(false)),
        };
        let (bytes, at_end) = (Arc::clone(&written.bytes), Arc::clone(&written.at_end));
        thread::spawn(move || {
            if let Some(mut pipe) = pipe {
                let mut buffer = vec![0u8; 64 * 1024];
                // A chunk at a time, and the lock with each: what was read is taken while the
                // rest may still be coming. A pipe that cannot be read is at its end.
                while let Ok(read) = pipe.read(&mut buffer)
                    && read != 0
                {
                    bytes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend_from_slice(&buffer[..read]);
                }
            }
            at_end.store(true, Ordering::Release);
        });
        written
    }

    fn at_end(&self) -> bool {
        self.at_end.load(Ordering::Acquire)
    }

    /// What was read so far.
    fn so_far(&self) -> Vec<u8> {
        std::mem::take(&mut *self.bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// How the program ended, in the words of the shell.
pub(crate) fn ended(status: Option<i32>) -> String {
    match status {
        Some(code) => format!("exited with status {code}"),
        None => String::from("was ended by a signal"),
    }
}

/// The end of what the program complained about: the lines that say why.
pub(crate) fn tail(complaint: &str) -> String {
    let lines: Vec<&str> = complaint
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(4)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LETTER: &str = "EDITME: cover title for probe

# A note to the person writing the series.
# Another one.

># A header

Signed-off-by: Probe <probe@example.org>

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 3,
    \"change-id\": \"20261207-probe-dfecd3601f64\",
    \"prefixes\": [\"RFC\"],
    \"history\": {\"v1\": [\"<cover-v1@example.org>\"]}
  }
}
";

    #[test]
    fn the_letter_goes_out_without_the_notes_and_the_tracking_stays() {
        let cover = Cover::read("abc", LETTER).expect("the cover letter is read");

        assert_eq!(cover.commit, "abc");
        assert_eq!(
            cover.lines,
            [
                "EDITME: cover title for probe",
                "",
                "# A header",
                "",
                "Signed-off-by: Probe <probe@example.org>",
            ]
        );
        assert_eq!(cover.tracking.series.revision, 3);
        assert_eq!(
            cover.tracking.series.change_id.as_deref(),
            Some("20261207-probe-dfecd3601f64")
        );
        assert_eq!(cover.tracking.series.prefixes, ["RFC"]);
        assert_eq!(
            cover.tracking.series.history,
            BTreeMap::from([(
                String::from("v1"),
                vec![String::from("<cover-v1@example.org>")]
            )])
        );
        assert_eq!(cover.tracking.series.base_branch, None);
    }

    #[test]
    fn tracking_that_is_not_b4_s_is_refused() {
        let bare = format!("Title\n\n{TRACKING}\n");
        let refused = Cover::read("abc", &bare).expect_err("nothing follows the marker");
        assert!(matches!(refused, CoverDamage::NoTracking), "{refused}");

        let damaged = format!("Title\n\n{TRACKING}\n# used internally\n{{ not json\n");
        let refused = Cover::read("abc", &damaged).expect_err("the tracking is not JSON");
        assert!(matches!(refused, CoverDamage::Tracking(_)), "{refused}");

        // What b4 keeps changes; what is not there is not an error.
        let least = format!(
            "Title\n\n{TRACKING}\n# used internally\n{{\"series\": {{\"revision\": 1}}}}\n"
        );
        let cover = Cover::read("abc", &least).expect("revision is all it needs");
        assert_eq!(cover.tracking.series.revision, 1);
        assert_eq!(cover.tracking.series.change_id, None);
        assert!(cover.tracking.series.prefixes.is_empty());
        assert!(cover.tracking.series.history.is_empty());
    }

    #[test]
    fn a_command_that_fails_says_how() {
        let dir = tempfile::tempdir().expect("a directory");

        let git = Git::at(dir.path()).expect_err("no repository here");

        let Error::Command {
            command,
            status,
            message,
            ..
        } = &git
        else {
            panic!("{git}")
        };
        assert_eq!(command, "git rev-parse --show-toplevel");
        assert_eq!(*status, Some(128));
        assert!(message.contains("not a git repository"), "{message}");
        assert!(
            git.to_string().contains(&dir.path().display().to_string()),
            "{git}"
        );
    }

    #[test]
    fn a_program_ended_for_running_too_long_takes_what_it_said_with_it() {
        let dir = tempfile::tempdir().expect("a directory");
        let ended = |command: &str| {
            said(
                "sh",
                &["-c", command],
                None,
                dir.path(),
                &BTreeMap::new(),
                Duration::from_millis(300),
            )
            .expect_err("it runs for too long")
            .to_string()
        };

        let complained = ended("echo 'half way' >&2; sleep 30");
        assert!(complained.contains("was ended after 0 s"), "{complained}");
        assert!(
            complained.contains("half way"),
            "what it complained about is kept: {complained}"
        );
        let said = ended("echo 'half out'; sleep 30");
        assert!(
            said.contains("half out"),
            "what it said is kept when it complained of nothing: {said}"
        );
        let silent = ended("sleep 30");
        assert!(!silent.contains("was ended after 0 s:"), "{silent}");
    }

    #[test]
    fn what_a_program_left_behind_holding_its_pipes_does_not_hold_loreroll() {
        let dir = tempfile::tempdir().expect("a directory");
        let none = BTreeMap::new();

        // Ended for running too long: what it left behind is ended with it, and loreroll
        // does not wait for what that one holds.
        let started = Instant::now();
        let ended = said(
            "sh",
            &["-c", "(sleep 5) & sleep 5"],
            None,
            dir.path(),
            &none,
            Duration::from_millis(300),
        )
        .expect_err("it runs for too long")
        .to_string();
        assert!(started.elapsed() < Duration::from_secs(4), "{ended}");
        assert!(ended.contains("was ended after 0 s"), "{ended}");

        // Ended well, with what it left behind still holding its pipes: what it said is
        // taken all the same, and loreroll goes on.
        let started = Instant::now();
        let done = said(
            "sh",
            &["-c", "echo out; (sleep 5) & exit 0"],
            None,
            dir.path(),
            &none,
            Duration::from_secs(60),
        )
        .expect("it ends");
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(
            (done.status, done.stdout()),
            (Some(0), String::from("out\n"))
        );
    }
}
