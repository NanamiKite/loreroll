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
    /// The work tree has changes to the files its commits track that are not committed. They
    /// would be taken for what the editor left, and end up in the patch.
    #[error("has changes not committed, which would end up in the patch: {0}")]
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
/// The work tree must hold no change to a tracked file that is not committed: what the editor
/// changes in the files the patch holds is folded into the patch. A file no commit tracks is
/// left as it is, whoever put it there — the editor's own backup among them.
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
    if !uncommitted.changed.is_empty() {
        return Err(NotStopped::Dirty(uncommitted.changed.join(", ")));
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
    /// What puts the series back, once the editor is done and [`Fix::stop`] ran. What the editor
    /// changed in the files the patch holds is staged and folded into the patch, and the patches
    /// after it are put back on top — where the fix and a later patch meet the same lines, git
    /// stops for the person to see to. A file no commit tracks is nobody's to fold: it stays
    /// where it is, and the plan's title names it. When the patch is as it was, the branch is
    /// checked out again as it was.
    pub fn resume(&self, git: &Git) -> Result<ActionPlan, Error> {
        let worktree = self.stop.cwd.as_path();
        let left = uncommitted(git, worktree)?;
        let left_alone = (!left.untracked.is_empty()).then(|| {
            format!(
                "; left as found, tracked by no commit: {}",
                left.untracked.join(", ")
            )
        });
        if left.changed.is_empty() {
            return Ok(ActionPlan {
                title: format!(
                    "back to `{}`, the patch as it was{}",
                    self.branch,
                    left_alone.unwrap_or_default()
                ),
                steps: vec![git_step(
                    worktree,
                    &["checkout", "--quiet", "--end-of-options", &self.branch],
                    "checks the branch out again",
                )],
            });
        }
        Ok(ActionPlan {
            title: format!(
                "fold what the editor changed into the patch, and put the patches after it \
                 back on top{}",
                left_alone.unwrap_or_default()
            ),
            steps: vec![
                git_step(
                    worktree,
                    &["add", "--update"],
                    "stages what was changed in the files the patch holds",
                ),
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

/// What the work tree holds that is not committed, as `git status` names it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Uncommitted {
    /// Changed, staged or removed: files the commits of the branch track.
    changed: Vec<String>,
    /// Files no commit tracks, whoever put them there.
    untracked: Vec<String>,
}

impl Uncommitted {
    /// What lines of `git status --porcelain` name, without the marks in front: an untracked
    /// file is said of in `??`, every other mark is a change to a tracked file.
    fn read(said: &str) -> Self {
        said.lines().fold(Self::default(), |mut found, line| {
            if let Some(named) = line.get(3..) {
                let named = named.trim().to_string();
                if line.starts_with("??") {
                    found.untracked.push(named);
                } else {
                    found.changed.push(named);
                }
            }
            found
        })
    }
}

/// What the work tree at `dir` holds that is not committed.
fn uncommitted(git: &Git, worktree: &Path) -> Result<Uncommitted, Error> {
    let said = run(
        "git",
        &["status", "--porcelain=v1"],
        worktree,
        git.environment(),
        PATIENCE,
    )?;
    Ok(Uncommitted::read(&String::from_utf8_lossy(&said)))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn what_status_names_is_read_without_its_marks_tracked_apart_from_the_rest() {
        let said = String::from(" M a.c\n?? new.h\nA  added.c\nx\n");

        assert_eq!(
            Uncommitted::read(&said),
            Uncommitted {
                changed: vec![String::from("a.c"), String::from("added.c")],
                untracked: vec![String::from("new.h")],
            }
        );
        assert_eq!(Uncommitted::read(""), Uncommitted::default());
    }
}
