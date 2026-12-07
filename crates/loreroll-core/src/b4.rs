//! `b4` asked for what it alone knows of a branch, and for what it alone does to one.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::checks::Checks;
use crate::git::{Git, Said, answered, run};
use crate::model::{ActionPlan, ActionStep, MsgId, Risk};

/// How long `b4` may take with one branch. It is Python, and it formats every patch of the
/// series before it answers.
const PATIENCE: Duration = Duration::from_secs(120);

/// How long `b4 prep --check` may take with a series: it runs the checker on every patch, and
/// a checker may build what it checks.
const CHECKING: Duration = Duration::from_secs(30 * 60);

/// Asks `b4 prep --show-info` about `branch`, in the work tree `at`: what the series is, and
/// which of b4's checks still ask for something before it can be sent. b4 looks at that work
/// tree before anything else, and refuses a dirty one.
pub fn show_info(git: &Git, branch: &str, at: &Path) -> Result<ShowInfo, Refusal> {
    let said = run(
        "b4",
        &["prep", "--show-info", branch],
        at,
        git.environment(),
        PATIENCE,
    )
    .map_err(Refusal::from)?;
    ShowInfo::read(branch, &String::from_utf8_lossy(&said))
}

/// Asks `b4 prep --check` about the series on the branch checked out in the work tree `at`:
/// what the checker said of each patch. b4 ends with 0 whatever the checker found, and says
/// everything on standard error. As before every look at a branch, it refuses a work tree
/// with uncommitted changes.
pub fn check(git: &Git, at: &Path) -> Result<Checks, Refusal> {
    let said = answered(
        "b4",
        &["prep", "--check"],
        None,
        at,
        git.environment(),
        CHECKING,
    )
    .map_err(Refusal::from)?;
    Ok(Checks::read(&said.stderr()))
}

/// What `b4 prep --show-info` says of a branch. What it says nothing of is `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowInfo {
    pub branch: String,
    pub cover_subject: Option<String>,
    pub base_branch: Option<String>,
    pub base_commit: Option<String>,
    /// The cover letter commit for the `commit` strategy.
    pub start_commit: Option<String>,
    pub end_commit: Option<String>,
    pub series_range: Option<String>,
    pub prefixes: Option<String>,
    pub change_id: Option<String>,
    pub revision: Option<u32>,
    pub cover_strategy: Option<String>,
    pub needs_editing: bool,
    pub needs_recipients: bool,
    pub has_prerequisites: bool,
    pub needs_auto_to_cc: bool,
    pub needs_checking: bool,
    pub needs_checking_deps: bool,
    pub preflight_checks_failing: bool,
    /// Abbreviated hash and subject of each commit of the series, as `git log` lists them.
    pub commits: Vec<(String, String)>,
}

impl ShowInfo {
    fn read(branch: &str, said: &str) -> Result<Self, Refusal> {
        let mut info = Self {
            branch: branch.to_string(),
            ..Self::default()
        };
        for line in said.lines().map(str::trim_end) {
            // b4 leaves out what it has nothing to say of.
            let Some((key, value)) = line.split_once(": ") else {
                continue;
            };
            let said = || Some(value.to_string());
            match key {
                "branch" => info.branch = value.to_string(),
                "cover-subject" => info.cover_subject = said(),
                "base-branch" => info.base_branch = said(),
                "base-commit" => info.base_commit = said(),
                "start-commit" => info.start_commit = said(),
                "end-commit" => info.end_commit = said(),
                "series-range" => info.series_range = said(),
                "prefixes" => info.prefixes = said(),
                "change-id" => info.change_id = said(),
                "revision" => info.revision = value.parse().ok(),
                "cover-strategy" => info.cover_strategy = said(),
                "needs-editing" => info.needs_editing = is_true(value),
                "needs-recipients" => info.needs_recipients = is_true(value),
                "has-prerequisites" => info.has_prerequisites = is_true(value),
                "needs-auto-to-cc" => info.needs_auto_to_cc = is_true(value),
                "needs-checking" => info.needs_checking = is_true(value),
                "needs-checking-deps" => info.needs_checking_deps = is_true(value),
                "preflight-checks-failing" => info.preflight_checks_failing = is_true(value),
                key if key.starts_with("commit-") => {
                    info.commits
                        .push((key["commit-".len()..].to_string(), value.to_string()));
                }
                _ => {}
            }
        }
        Ok(info)
    }
}

/// b4 writes its flags the way Python prints them.
fn is_true(said: &str) -> bool {
    said == "True"
}

/// Why `b4` said nothing about a branch.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// `b4` is not installed, or cannot run here.
    #[error("`b4` could not be run: {0}")]
    Unavailable(String),
    /// The work tree of the branch has changes that were not committed.
    #[error("`b4` works on a branch only in a work tree without uncommitted changes")]
    Dirty,
    #[error("`b4` does not manage this branch")]
    NotManaged,
    /// The branch is checked out in no work tree.
    #[error("is checked out in no work tree, and `b4` works on a branch where it is checked out")]
    UncheckedOut,
    #[error("{0}")]
    Other(String),
}

impl From<crate::Error> for Refusal {
    fn from(error: crate::Error) -> Self {
        let said = error.to_string();
        if let Some((_, why)) = said.split_once("could not be run: ") {
            Refusal::Unavailable(why.trim().to_string())
        } else if said.contains("uncommitted changes") {
            Refusal::Dirty
        } else if said.contains("not a prep-managed branch") {
            Refusal::NotManaged
        } else if said.contains("git-filter-repo") {
            Refusal::Unavailable(String::from(
                "it needs git-filter-repo, which is not installed",
            ))
        } else {
            Refusal::Other(said)
        }
    }
}

/// What is done about the trailers a series' review collected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trailers {
    /// `b4 trailers -u` stopped before it changes anything: it says which trailers it would
    /// add.
    pub preview: ActionPlan,
    /// The same let to run: it adds them to the patches, rewriting the commits of the branch.
    pub apply: ActionPlan,
}

impl Trailers {
    /// The two, for the series on `branch` as its work tree `worktree` holds it. b4 reads
    /// the review from the mailbox `mbox`, the thread that starts at `msgid`, and is asked
    /// for nothing else.
    pub fn on(branch: &str, worktree: &Path, msgid: &MsgId, mbox: &Path) -> Self {
        let asked = |answered: bool| {
            let mut argv = vec![String::from("b4")];
            if !answered {
                // b4 asks before it rewrites anything, unless it is told not to.
                argv.push(String::from("-n"));
            }
            argv.extend(
                [
                    "--offline-mode",
                    "--no-stdin",
                    "trailers",
                    "-u",
                    "--use-local-mbox",
                ]
                .map(String::from),
            );
            argv.push(mbox.display().to_string());
            // A Message-ID may start with a dash: after `--` b4 takes it for what it is.
            argv.push(String::from("--"));
            argv.push(msgid.as_str().to_string());
            argv
        };
        let plan = |step| ActionPlan {
            title: format!("add the trailers the review of {branch} collected"),
            steps: vec![step],
        };
        let cwd = worktree.to_path_buf();
        Self {
            preview: plan(ActionStep {
                argv: asked(true),
                // Answered so, b4 only lists what it found.
                stdin: Some(String::from("n\n")),
                cwd,
                env: BTreeMap::new(),
                risk: Risk::ReadOnly,
                summary: String::from(
                    "b4 trailers -u, declined: says which trailers the review collected",
                ),
            }),
            apply: plan(ActionStep {
                argv: asked(false),
                stdin: None,
                cwd: worktree.to_path_buf(),
                env: BTreeMap::new(),
                risk: Risk::LocalMutate,
                summary: String::from(
                    "b4 trailers -u: adds the trailers the review collected to the patches",
                ),
            }),
        }
    }

    /// Reads what b4 came to once [`Self::apply`] or [`Self::preview`] ran and said what
    /// `said` holds. `Err` when it refused, with its own reason.
    pub(crate) fn read(&self, apply: bool, said: &Said) -> Result<Collected, Refusal> {
        let step = |apply| {
            if apply {
                &self.apply.steps[0]
            } else {
                &self.preview.steps[0]
            }
        };
        match (apply, said.status) {
            (true, Some(0)) => Ok(Collected::Done(listing(&said.stderr()))),
            // b4 ends with 130 when its question is answered with anything but yes.
            (false, Some(130)) => Ok(Collected::WouldAdd {
                listed: listing(&said.stderr())
                    .trim_end_matches('\n')
                    .trim_end_matches("---")
                    .trim_end()
                    .to_string(),
                apply: self.apply.clone(),
            }),
            (false, Some(0)) => Ok(Collected::NothingToAdd),
            (apply, _) => Err(refused(step(apply), said)),
        }
    }
}

/// What `b4 trailers -u` came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Collected {
    /// Stopped short, b4 lists the trailers it would add. `apply` is what adds them.
    WouldAdd { listed: String, apply: ActionPlan },
    /// Stopped short, b4 found nothing to add.
    NothingToAdd,
    /// b4 was let to run, and says what it did: `Trailers updated.`, or that there was
    /// nothing to update.
    Done(String),
}

/// b4's words without what comes of how loreroll runs it: that it is offline, and that it
/// left without changing anything when it was stopped.
fn listing(said: &str) -> String {
    said.lines()
        .filter(|line| {
            !line.starts_with("Running in OFFLINE mode") && *line != "Exiting without changes."
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// b4's refusal, told apart from what only comes of the way it was run.
fn refused(step: &ActionStep, said: &Said) -> Refusal {
    Refusal::from(crate::Error::Command {
        command: step.shown(),
        dir: step.cwd.display().to_string(),
        status: said.status,
        message: said.stderr().trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAID: &str = "branch: b4/probe
cover-subject: EDITME: cover title for probe
base-commit: 44fb582683898a8a0e0d87215b6b7238355472fb
start-commit: 801491d4c81f9033d5e703712f38c8ef5ed335e1
end-commit: 030276629742a21cd9c0b2b352d4c66cee6ee5c3
series-range: 801491d4c81f9033d5e703712f38c8ef5ed335e1..030276629742a21cd9c0b2b352d4c66cee6ee5c3
change-id: 20261207-probe-dfecd3601f64
revision: 1
cover-strategy: commit
needs-editing: True
needs-recipients: True
has-prerequisites: False
needs-auto-to-cc: True
needs-checking: False
needs-checking-deps: False
preflight-checks-failing: True
commit-0302766: probe: return it
commit-425669b: probe: add a variable
";

    #[test]
    fn what_b4_says_is_read_line_by_line() {
        let info = ShowInfo::read("probe", SAID).expect("b4 said something");

        assert_eq!(info.branch, "b4/probe");
        assert_eq!(
            info.cover_subject.as_deref(),
            Some("EDITME: cover title for probe")
        );
        // b4 leaves out what it has nothing to say of.
        assert_eq!(info.base_branch, None);
        assert_eq!(
            info.base_commit.as_deref(),
            Some("44fb582683898a8a0e0d87215b6b7238355472fb")
        );
        assert_eq!(info.revision, Some(1));
        assert_eq!(
            info.change_id.as_deref(),
            Some("20261207-probe-dfecd3601f64")
        );
        assert_eq!(info.cover_strategy.as_deref(), Some("commit"));
        assert!(info.needs_editing && info.needs_recipients && info.needs_auto_to_cc);
        assert!(info.preflight_checks_failing);
        assert!(!(info.needs_checking || info.needs_checking_deps || info.has_prerequisites));
        assert_eq!(
            info.commits,
            [
                (String::from("0302766"), String::from("probe: return it")),
                (
                    String::from("425669b"),
                    String::from("probe: add a variable")
                ),
            ]
        );
    }

    #[test]
    fn a_branch_that_is_no_series_and_a_dirty_work_tree_are_told_apart() {
        let dirty = crate::Error::Command {
            command: String::from("b4 prep --show-info b4/probe"),
            dir: String::from("/repo"),
            status: Some(1),
            message: String::from(
                "exited with status 1: CRITICAL: Repository contains uncommitted changes.\n          Stash or commit them first.",
            ),
        };
        assert!(matches!(Refusal::from(dirty), Refusal::Dirty));

        let unmanaged = crate::Error::Command {
            command: String::from("b4 prep --show-info main"),
            dir: String::from("/repo"),
            status: Some(1),
            message: String::from(
                "exited with status 1: CRITICAL: This is not a prep-managed branch.",
            ),
        };
        assert!(matches!(Refusal::from(unmanaged), Refusal::NotManaged));

        let missing = crate::Error::Command {
            command: String::from("b4 prep --show-info main"),
            dir: String::from("/repo"),
            status: None,
            message: String::from("could not be run: No such file or directory (os error 2)"),
        };
        assert!(matches!(Refusal::from(missing), Refusal::Unavailable(_)));
    }

    fn trailers() -> Trailers {
        Trailers::on(
            "b4/probe",
            Path::new("/work tree"),
            &MsgId::new("p1@example.org"),
            Path::new("/kept/thread.mbox"),
        )
    }

    fn said(status: Option<i32>, err: &str) -> Said {
        Said {
            status,
            out: Vec::new(),
            err: err.as_bytes().to_vec(),
        }
    }

    #[test]
    fn the_preview_is_declined_and_adds_nothing_and_the_apply_is_let_to() {
        let trailers = trailers();
        let [preview] = &trailers.preview.steps[..] else {
            panic!("the preview is one step");
        };
        let [apply] = &trailers.apply.steps[..] else {
            panic!("the apply is one step");
        };
        assert_eq!(
            preview.argv,
            [
                "b4",
                "--offline-mode",
                "--no-stdin",
                "trailers",
                "-u",
                "--use-local-mbox",
                "/kept/thread.mbox",
                "--",
                "p1@example.org",
            ]
            .map(String::from)
        );
        assert_eq!(preview.stdin.as_deref(), Some("n\n"));
        // Told not to ask, b4 needs no answer.
        assert_eq!(apply.stdin, None);
        assert_eq!(apply.argv[1], "-n");
        assert_eq!(&apply.argv[2..], &preview.argv[1..]);
        assert_eq!(
            (preview.risk, apply.risk),
            (Risk::ReadOnly, Risk::LocalMutate)
        );
        assert_eq!(preview.cwd, Path::new("/work tree"));
        assert_eq!(preview.cwd, apply.cwd);
        assert!(!trailers.preview.needs_confirm());
        assert!(trailers.apply.needs_confirm());
    }

    #[test]
    fn what_b4_came_to_is_read_from_how_it_ended_and_from_what_it_said() {
        let trailers = trailers();
        let listed = said(
            Some(130),
            "Running in OFFLINE mode\nFinding code-review trailers for 1 commits...\n---\nprobe: check the return value\n  + Reviewed-by: Rev <rev@example.org>\n    via: https://lore.kernel.org/all/r1@example.org\n---\nExiting without changes.\n",
        );
        let Collected::WouldAdd { listed, apply } =
            trailers.read(false, &listed).expect("b4 looked")
        else {
            panic!("b4 found trailers");
        };
        assert_eq!(
            listed,
            "Finding code-review trailers for 1 commits...\n---\nprobe: check the return value\n  + Reviewed-by: Rev <rev@example.org>\n    via: https://lore.kernel.org/all/r1@example.org"
        );
        assert_eq!(apply, trailers.apply, "what is offered is what was planned");
        assert_eq!(
            trailers.read(false, &said(Some(0), "No trailer updates found.")),
            Ok(Collected::NothingToAdd)
        );
        assert!(matches!(
            trailers.read(
                false,
                &said(Some(1), "CRITICAL: git-filter-repo is not installed")
            ),
            Err(Refusal::Unavailable(_))
        ));

        let done = "Invoking git-filter-repo to update trailers.\nTrailers updated.";
        assert_eq!(
            trailers.read(true, &said(Some(0), done)),
            Ok(Collected::Done(String::from(done)))
        );
        assert!(matches!(
            trailers.read(
                true,
                &said(
                    Some(1),
                    "CRITICAL: Repository contains uncommitted changes."
                )
            ),
            Err(Refusal::Dirty)
        ));
    }
}
