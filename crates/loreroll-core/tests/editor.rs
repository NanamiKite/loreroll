//! The editor b4 runs for a cover letter. b4 asks git what the editor is before it asks the
//! environment, so where the repository names one, an `EDITOR` in the environment changes
//! nothing: the editor loreroll names is put where b4 asks git. The real `b4` runs, offline,
//! on a repository on this machine.

#[path = "common/repo.rs"]
mod repo;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use loreroll_core::action;
use loreroll_core::editor;
use loreroll_core::git::TRACKING;
use loreroll_core::model::{ActionStep, Risk};
use repo::Repo;

/// What the cover letter is to say once the editor is done with it.
const WANT: &str = "probe: a series\n\nTo: list@example.org\n\nThe series does a thing.\n";

/// Whether `b4` is installed here, with what it needs to store a changed cover letter.
#[allow(clippy::expect_used)]
fn has_b4() -> bool {
    [
        &["b4", "--version"][..],
        &["git", "filter-repo", "--version"][..],
    ]
    .iter()
    .all(|program| {
        let [name, args @ ..] = program else {
            return false;
        };
        Command::new(name)
            .args(args)
            .output()
            .expect("the program is looked for")
            .status
            .success()
    })
}

/// The repository with its series on `b4/probe`, left checked out as the work tree the person
/// rerolls in has it, and an editor configured that changes nothing.
fn held() -> Repo {
    let repo = Repo::new();
    repo.series();
    repo.git(&["checkout", "-q", "b4/probe"]);
    repo.git(&["config", "core.editor", "false"]);
    repo
}

/// The step that has b4 open the cover letter of the branch checked out in `worktree` in the
/// editor.
fn editing(worktree: &Path) -> ActionStep {
    ActionStep {
        argv: ["b4", "prep", "--edit-cover"].map(String::from).to_vec(),
        stdin: None,
        cwd: worktree.to_path_buf(),
        env: BTreeMap::new(),
        risk: Risk::LocalMutate,
        summary: String::from("b4 prep --edit-cover: opens the cover letter in the editor"),
    }
}

/// The cover letter as the branch holds it: what the commit carrying b4's tracking says
/// before the tracking.
fn cover(repo: &Repo) -> String {
    let said = repo.git(&["log", "-1", "--format=%B", "--grep", TRACKING, "-F"]);
    said.split(TRACKING)
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_string()
}

#[test]
fn the_editor_is_the_repository_s_then_the_environment_s_then_vi() {
    let repo = Repo::new();
    let git = repo.opened();

    assert_eq!(editor::of(&git, None), ["vi"]);
    assert_eq!(
        editor::of(&git, Some(OsStr::new("env 'an editor' --wait"))),
        ["env", "an editor", "--wait"]
    );

    repo.git(&["config", "core.editor", "repo 'editor'"]);

    assert_eq!(
        editor::of(&git, Some(OsStr::new("env editor"))),
        ["repo", "editor"]
    );
}

#[test]
fn the_editor_loreroll_names_is_the_one_b4_runs_where_the_repository_names_one() {
    if !has_b4() {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let repo = held();
    let git = repo.opened();
    let before = cover(&repo);
    let prepared = tempfile::tempdir().expect("a place for what was written");
    let file = prepared.path().join("cover");
    std::fs::write(&file, WANT).expect("the cover is written");

    // Told of an editor by the environment alone, b4 runs the one the repository names.
    let untaken = editing(repo.path()).in_env("EDITOR", &format!("cp '{}'", file.display()));
    let said = action::execute(&untaken, git.environment()).expect("b4 runs");

    assert!(
        said.stderr().contains("Cover letter unchanged."),
        "{said:?}"
    );
    assert_eq!(cover(&repo), before);

    // Told of it where b4 asks git, the editor loreroll names is the one that runs.
    let taken = editor::taking_over(
        editing(repo.path()),
        &["cp".to_string(), file.display().to_string()],
    );
    let said = action::execute(&taken, git.environment()).expect("b4 runs");

    assert_eq!(said.status, Some(0), "{}", said.stderr());
    assert!(said.stderr().contains("Cover letter updated."), "{said:?}");
    assert_eq!(cover(&repo), WANT.trim_end());
}
