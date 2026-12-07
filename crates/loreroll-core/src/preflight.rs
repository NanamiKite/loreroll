//! What is done about a series before it is sent: what the checker said of each patch, and
//! how a finding is fixed by hand.

use std::collections::BTreeMap;
use std::path::Path;

use crate::Error;
use crate::b4::{self, Refusal};
use crate::checks::{Checks, Finding};
use crate::editor;
use crate::git::{Git, PATIENCE, run};
use crate::local::Series;
use crate::model::{ActionPlan, ActionStep, Risk};

/// Asks `b4 prep --check` what the checker said of each patch of the series, in the work tree
/// its branch is checked out in.
pub fn check(git: &Git, series: &Series) -> Result<Checks, Refusal> {
    let worktree = series.worktree.as_deref().ok_or(Refusal::UncheckedOut)?;
    b4::check(git, worktree)
}

/// Why the patch a finding is about is not stopped at.
#[derive(Debug, thiserror::Error)]
pub enum NotStopped {
    /// The series' branch is checked out in no work tree, so there is no file to open.
    #[error("is checked out in no work tree")]
    UncheckedOut,
    /// The checker named no file and line, as for a whole patch.
    #[error("names no file and line to open")]
    NoPlace,
    /// The work tree has what is not committed. It would be taken for what the editor left,
    /// and end up in the patch.
    #[error("has what is not committed, which would end up in the patch: {0}")]
    Dirty(String),
    #[error(transparent)]
    Git(#[from] Error),
}

/// The patch a finding is about, stopped at in the work tree of the series, with the finding
/// opened in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    /// Checks out the patch as the checker saw it. Run first.
    pub stop: ActionStep,
    /// The editor on the file, at its line. Run where the person sees it, once `stop` ran:
    /// the line is where the finding says, as that patch has it.
    pub open: ActionStep,
    branch: String,
    /// The patch as the series holds it before the fix.
    patch: String,
}

/// Stops the series at the patch a finding is about, in the work tree of the series, so that
/// the editor opens on the line as the checker saw it: with the patches after it applied, the
/// line may have moved or gone. Until [`Fix::resume`] ran, HEAD is at the patch, and the
/// branch is checked out in no work tree; `git checkout` of it is the whole way back.
///
/// The work tree must hold nothing that is not committed: what the editor leaves is folded
/// into the patch whole.
pub fn stop_at(
    git: &Git,
    series: &Series,
    patch: usize,
    finding: &Finding,
    editor: &[String],
) -> Result<Fix, NotStopped> {
    let worktree = series.worktree.as_deref().ok_or(NotStopped::UncheckedOut)?;
    let at = series.patches.get(patch).ok_or_else(|| Error::Branch {
        branch: series.branch.clone(),
        message: format!("has no patch number {patch}"),
    })?;
    let Some((file, line)) = finding.place() else {
        return Err(NotStopped::NoPlace);
    };
    let uncommitted = uncommitted(git, worktree)?;
    if !uncommitted.is_empty() {
        return Err(NotStopped::Dirty(uncommitted.join(", ")));
    }
    Ok(Fix {
        stop: git_step(
            worktree,
            &["checkout", "--quiet", "--detach", &at.id],
            "checks out the patch as the checker saw it",
        ),
        open: editor::open_at(editor, &worktree.join(file), line, worktree),
        branch: series.branch.clone(),
        patch: at.id.clone(),
    })
}

impl Fix {
    /// What puts the series back, once the editor is done and [`Fix::stop`] ran. When the work
    /// tree has what the editor left, it is staged and folded into the patch, and the patches
    /// after it are put back on top — where the fix and a later patch meet the same lines,
    /// git stops for the person to see to. When nothing is left, the branch is checked out
    /// again as it was.
    pub fn resume(&self, git: &Git) -> Result<ActionPlan, Error> {
        let worktree = self.stop.cwd.as_path();
        if uncommitted(git, worktree)?.is_empty() {
            return Ok(ActionPlan {
                title: format!("back to `{}`, the patch as it was", self.branch),
                steps: vec![git_step(
                    worktree,
                    &["checkout", "--quiet", "--end-of-options", &self.branch],
                    "checks the branch out again",
                )],
            });
        }
        Ok(ActionPlan {
            title:
                "fold what the editor left into the patch, and put the patches after it back on top"
                    .to_string(),
            steps: vec![
                git_step(worktree, &["add", "--all"], "stages what the editor left"),
                git_step(
                    worktree,
                    &["commit", "--quiet", "--amend", "--no-edit"],
                    "folds it into the patch",
                ),
                git_step(
                    worktree,
                    &[
                        "rebase",
                        "--onto",
                        "HEAD",
                        "--end-of-options",
                        &self.patch,
                        &self.branch,
                    ],
                    "puts the patches after it back on top",
                ),
            ],
        })
    }
}

/// A step of git run with `argv` in the work tree, changing what the series holds.
fn git_step(worktree: &Path, argv: &[&str], summary: &str) -> ActionStep {
    ActionStep {
        argv: std::iter::once(String::from("git"))
            .chain(argv.iter().map(|word| word.to_string()))
            .collect(),
        stdin: None,
        cwd: worktree.to_path_buf(),
        env: BTreeMap::new(),
        risk: Risk::LocalMutate,
        summary: String::from(summary),
    }
}

/// What the work tree holds that is not committed, changed and untracked alike, as
/// `git status` names it.
fn uncommitted(git: &Git, worktree: &Path) -> Result<Vec<String>, Error> {
    let said = run(
        "git",
        &["status", "--porcelain=v1"],
        worktree,
        git.environment(),
        PATIENCE,
    )?;
    Ok(uncommitted_in(&String::from_utf8_lossy(&said)))
}

/// What lines of `git status --porcelain` name, without the marks in front.
fn uncommitted_in(said: &str) -> Vec<String> {
    said.lines()
        .map(|line| line.get(3..).unwrap_or_default().trim().to_string())
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn what_status_names_is_read_without_its_marks_and_a_short_line_is_nothing() {
        let said = String::from(" M a.c\n?? new.h\nA  added.c\nx\n");

        assert_eq!(uncommitted_in(&said), ["a.c", "new.h", "added.c", ""]);
        assert!(uncommitted_in("").is_empty());
    }
}
