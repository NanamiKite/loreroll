//! The series b4 prep manages in a repository: where each one stands, and what b4 says of it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::b4::{Refusal, ShowInfo, Trailers, show_info};
use crate::diff::{parse_diff, parse_patch};
use crate::git::{Commit, Cover, Git, SentTag};
use crate::mail::clean_msgid;
use crate::model::{DiffFile, DiffLineId, LoreLocator, MsgId};

/// A repository as the contributor works in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    /// The top level of the work tree loreroll was started in.
    pub root: PathBuf,
    /// The branch checked out there; `None` when it is detached.
    pub current: Option<String>,
    /// The series on the branches of the repository, the one last committed to first.
    pub series: Vec<Series>,
    /// Branches b4 manages whose cover letter cannot be read, and why.
    pub unreadable: Vec<Unreadable>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreadable {
    pub branch: String,
    pub reason: String,
}

/// One series, on one branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Series {
    pub branch: String,
    pub cover: Cover,
    /// The commit the series is made against.
    pub base_commit: Option<String>,
    pub tip: String,
    /// The commits of the series, oldest first.
    pub patches: Vec<Commit>,
    /// The work tree the branch is checked out in, when one has it.
    pub worktree: Option<PathBuf>,
    /// That work tree has changes to tracked files that were not committed.
    pub dirty: bool,
    /// The versions sent, oldest first.
    pub sent: Vec<Sent>,
    /// What `b4 prep --show-info` says of the branch, when it was asked and answered.
    pub said: Option<ShowInfo>,
    /// Why b4 said nothing, when it was asked and did not.
    pub unsaid: Option<String>,
    /// Whether the patches are all here: where the series starts is known. A series whose
    /// letter is not its first commit has none here until b4 says where it starts.
    #[serde(default)]
    pub known: bool,
}

/// A version of a series that was sent, as b4 tagged it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sent {
    pub version: u32,
    /// As `sent/20261207-probe-dfecd3601f64-v1`.
    pub tag: String,
    /// The commit the tag points at.
    pub commit: String,
    /// The commit that version was made against, when the tag says.
    pub base_commit: Option<String>,
    /// The cover letter as sent.
    pub letter: Vec<String>,
}

/// One patch of a series as the branch holds it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPatch {
    pub commit: String,
    pub subject: String,
    /// Name and address, as `Name <address>`.
    pub author: String,
    /// Author date as unix seconds.
    pub date: Option<i64>,
    /// The commit message without its title, one entry per line.
    pub message: Vec<String>,
    /// What stands between the first `---` and the end of the message. b4 keeps it there
    /// while the series is worked on, and drops it when the series is sent.
    pub notes: Vec<String>,
    /// Diff line ids start at 0 in each patch.
    pub files: Vec<DiffFile>,
    /// As `git patch-id --stable` computes it from the commit's diff. Absent when the commit
    /// changes nothing.
    pub patch_id: Option<String>,
}

/// The commits of a series as patches, read through git.
pub fn patches(git: &Git, commits: &[Commit]) -> Result<Vec<LocalPatch>, Error> {
    commits
        .iter()
        .map(|commit| read_patch(git, commit))
        .collect()
}

/// One commit as a patch. `git show` writes its message, a zero byte, then its diff.
fn read_patch(git: &Git, commit: &Commit) -> Result<LocalPatch, Error> {
    let shown = git.shown(&commit.id)?;
    let shown = String::from_utf8_lossy(&shown);
    let (message, diff) = shown.split_once('\0').unwrap_or(("", shown.as_ref()));
    let mut next_id = DiffLineId::FIRST;
    // The title is everything up to the first empty line of the message.
    let prose: Vec<&str> = message
        .lines()
        .skip_while(|line| !line.trim().is_empty())
        .collect();
    let body = parse_patch(&prose, &mut next_id);
    let lines: Vec<&str> = diff.lines().collect();
    let files = parse_diff(&lines, &mut next_id);
    Ok(LocalPatch {
        commit: commit.id.clone(),
        subject: commit.subject.clone(),
        author: commit.author.clone(),
        date: Some(commit.seconds),
        message: body.message,
        notes: body.notes,
        patch_id: git.patch_id(&files)?,
        files,
    })
}

/// Finds the series on the branches of the repository behind `git`, without asking b4. A
/// branch b4 manages is known by the cover letter commit on it, which git tells of from a work
/// tree however uncommitted.
pub fn find(git: &Git) -> Result<Workspace, Error> {
    let managed = git.managed()?;
    let mut worktrees = BTreeMap::new();
    for (at, branch) in git.worktrees()? {
        // A branch is checked out in one work tree at a time.
        if let Some(branch) = branch {
            worktrees.entry(branch).or_insert(at);
        }
    }
    let tags = git.sent_tags()?;
    let mut workspace = Workspace {
        root: git.root().to_path_buf(),
        current: git.current_branch()?,
        series: Vec::new(),
        unreadable: Vec::new(),
    };
    let mut found = Vec::new();
    for branch in git.branches()? {
        if !managed.contains(&branch.name) {
            continue;
        }
        let cover = match git.cover_of(&branch.name) {
            Ok(Some(cover)) => cover,
            Ok(None) => continue,
            // One branch that cannot be read is no reason to hide the others.
            Err(Error::Branch { branch, message }) => {
                workspace.unreadable.push(Unreadable {
                    branch,
                    reason: message,
                });
                continue;
            }
            Err(error) => return Err(error),
        };
        let known = git.cover_strategy(&branch.name)? == "commit";
        let (base_commit, patches) = if known {
            (
                cover.parent.clone(),
                git.commits(&format!("{}..{}", cover.commit, branch.tip))?,
            )
        } else {
            // The letter is kept elsewhere in the series, and where the series starts is
            // for b4 to say.
            (None, Vec::new())
        };
        let (worktree, dirty) = match worktrees.get(&branch.name) {
            // A work tree whose directory was removed goes on being listed until it is
            // pruned, and cannot be asked: the branch is as one checked out nowhere.
            Some(at) if at.is_dir() => (Some(at.clone()), git.dirty(at)?),
            _ => (None, false),
        };
        let change_id = cover.tracking.series.change_id.clone();
        found.push((
            branch.committed,
            Series {
                sent: sent_of(&tags, &branch.name, change_id.as_deref()),
                branch: branch.name,
                cover,
                base_commit,
                tip: branch.tip,
                patches,
                worktree,
                dirty,
                said: None,
                unsaid: None,
                known,
            },
        ));
    }
    found.sort_by_key(|(committed, _)| std::cmp::Reverse(*committed));
    workspace.series = found.into_iter().map(|(_, series)| series).collect();
    Ok(workspace)
}

/// Has b4 say what it alone knows of a series, and takes from its answer what only b4 can
/// tell: where a series starts whose cover letter is not the first commit of it. `Err` when
/// b4 said nothing: the reason stays with the series, and what b4 said before does not.
pub fn ask(git: &Git, series: &mut Series) -> Result<(), Refusal> {
    // b4 looks at the work tree it runs in before anything else, so it runs in the series'
    // own: what it says of the branch does not depend on where loreroll was started.
    let at = series.worktree.as_deref().unwrap_or(git.root());
    let said = match show_info(git, &series.branch, at) {
        Ok(said) => said,
        Err(refusal) => {
            series.said = None;
            series.unsaid = Some(refusal.to_string());
            return Err(refusal);
        }
    };
    series.unsaid = None;
    if let (Some(start), Some(end)) = (&said.start_commit, &said.end_commit) {
        // b4 said where the series starts: its patches are known, be there any.
        series.known = true;
        if start != end && series.patches.is_empty() {
            series.patches = git
                .commits(&format!("{start}..{end}"))
                .map_err(|error| Refusal::Other(error.to_string()))?;
        }
        series.base_commit = said.base_commit.clone();
    }
    series.said = Some(said);
    Ok(())
}

impl Series {
    /// The title of the cover letter.
    pub fn subject(&self) -> &str {
        self.cover.lines.first().map_or("", String::as_str)
    }

    /// What the ticks next to the series' comments are kept under: its change-id, or its
    /// branch while it carries none.
    pub fn key(&self) -> &str {
        self.cover
            .tracking
            .series
            .change_id
            .as_deref()
            .unwrap_or(&self.branch)
    }

    /// Whether the patches are all here.
    pub fn patches_known(&self) -> bool {
        self.known
    }

    /// The versions sent, oldest first: those the tags under `sent/` were made for, and
    /// those the cover letter remembers the threads of.
    pub fn versions(&self) -> Vec<u32> {
        let remembered = self
            .cover
            .tracking
            .series
            .history
            .keys()
            .filter_map(|key| key.trim_start_matches('v').parse().ok());
        let mut versions: Vec<u32> = self
            .sent
            .iter()
            .map(|sent| sent.version)
            .chain(remembered)
            .collect();
        versions.sort_unstable();
        versions.dedup();
        versions
    }

    /// The version sent last, when one was.
    pub fn last_sent(&self) -> Option<u32> {
        self.versions().pop()
    }

    /// Where the archive keeps the thread of `version`: under the Message-ID its cover
    /// letter was last sent with, which the letter remembers as mail writes it, within angle
    /// brackets. The identifier is taken bare, as [`parse_locator`](crate::lore::parse_locator)
    /// takes it from an address: the archive is asked by the same name, and the copy kept
    /// for one is the copy found for the other. `Err` when the letter remembers none.
    pub fn thread_of(&self, version: u32) -> Result<LoreLocator, Error> {
        let sent = self
            .cover
            .tracking
            .series
            .history
            .get(&format!("v{version}"));
        let msgid = sent
            .and_then(|sent| sent.last())
            .and_then(|msgid| clean_msgid(msgid))
            .ok_or(Error::Unrecorded { version })?;
        Ok(LoreLocator {
            base_url: crate::lore::base_url(),
            inbox: crate::lore::DEFAULT_INBOX.to_string(),
            msgid,
        })
    }

    /// What adds the trailers the review of the thread in `mbox` collected, the thread that
    /// starts at `msgid`. b4 rewrites the branch where it is checked out, so `Err` when no
    /// work tree has it, or that one has changes not committed.
    pub fn trailers(&self, msgid: &MsgId, mbox: &Path) -> Result<Trailers, Refusal> {
        if self.dirty {
            return Err(Refusal::Dirty);
        }
        let worktree = self.worktree.as_deref().ok_or(Refusal::UncheckedOut)?;
        Ok(Trailers::on(&self.branch, worktree, msgid, mbox))
    }
}

/// The tags under `sent/` that were made for versions of the series. b4 names them after the
/// change-id, or after the branch when the series carries none.
fn sent_of(tags: &[SentTag], branch: &str, change_id: Option<&str>) -> Vec<Sent> {
    let base = change_id
        .map(str::to_string)
        .unwrap_or_else(|| branch.trim_start_matches("b4/").to_string());
    let mut sent: Vec<Sent> = tags
        .iter()
        .filter_map(|tag| {
            let version = tag
                .name
                .strip_prefix("sent/")?
                .strip_prefix(base.as_str())?
                .strip_prefix("-v")?
                .parse()
                .ok()?;
            Some(Sent {
                version,
                tag: tag.name.clone(),
                commit: tag.commit.clone(),
                base_commit: said_in(&tag.letter, "base-commit"),
                letter: tag.letter.clone(),
            })
        })
        .collect();
    sent.sort_by_key(|sent| sent.version);
    sent
}

/// What the letter says after `trailer:`, when it says it.
fn said_in(letter: &[String], trailer: &str) -> Option<String> {
    letter.iter().find_map(|line| {
        line.split_once(':')
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case(trailer))
            .map(|(_, value)| value.trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, letter: &[&str]) -> SentTag {
        SentTag {
            name: name.to_string(),
            commit: String::from("tip"),
            letter: letter.iter().map(|line| line.to_string()).collect(),
        }
    }

    #[test]
    fn sent_tags_are_named_after_the_change_id_or_the_branch() {
        let tags = [
            tag(
                "sent/20261207-probe-dfecd3601f64-v1",
                &[
                    "[PATCH 0/2] probe: a series",
                    "",
                    "base-commit: 44fb5826",
                    "change-id: 20261207-probe-dfecd3601f64",
                ],
            ),
            tag("sent/20261207-probe-dfecd3601f64-v2", &[]),
            // Another series whose change-id starts the same way.
            tag("sent/20261207-probe-dfecd3601f64a-v1", &[]),
            tag("sent/probe-v1", &[]),
            tag("sent/other-v1", &[]),
        ];

        let sent = sent_of(&tags, "b4/probe", Some("20261207-probe-dfecd3601f64"));
        assert_eq!(
            sent.iter()
                .map(|sent| (sent.version, sent.tag.as_str()))
                .collect::<Vec<_>>(),
            [
                (1, "sent/20261207-probe-dfecd3601f64-v1"),
                (2, "sent/20261207-probe-dfecd3601f64-v2")
            ]
        );
        assert_eq!(sent[0].base_commit.as_deref(), Some("44fb5826"));
        assert_eq!(sent[1].base_commit, None);

        // Without a change-id b4 names the tag after the branch, without its `b4/`.
        let sent = sent_of(&tags, "b4/probe", None);
        assert_eq!(
            sent.iter()
                .map(|sent| sent.tag.as_str())
                .collect::<Vec<_>>(),
            ["sent/probe-v1"]
        );
        assert!(sent_of(&tags, "main", None).is_empty());
    }
}
