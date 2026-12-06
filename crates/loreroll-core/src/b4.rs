//! `b4` asked for what it alone knows of a branch.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::git::{Git, run};

/// How long `b4` may take with one branch. It is Python, and it formats every patch of the
/// series before it answers.
const PATIENCE: Duration = Duration::from_secs(120);

/// Asks `b4 prep --show-info` about `branch`: what the series is, and which of b4's checks
/// still ask for something before it can be sent.
pub fn show_info(git: &Git, branch: &str) -> Result<ShowInfo, Refusal> {
    let said = run(
        "b4",
        &["prep", "--show-info", branch],
        git.root(),
        git.environment(),
        PATIENCE,
    )
    .map_err(Refusal::from)?;
    ShowInfo::read(branch, &String::from_utf8_lossy(&said))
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
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    /// `b4` is not installed, or cannot run `prep` here.
    #[error("`b4 prep` could not be run: {0}")]
    Unavailable(String),
    /// `b4 prep` reads a branch only from a work tree without uncommitted changes.
    #[error("`b4 prep` reads a branch only from a work tree without uncommitted changes")]
    Dirty,
    #[error("`b4` does not manage this branch")]
    NotManaged,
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
}
