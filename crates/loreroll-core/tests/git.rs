//! A repository on this machine, with `git` and `b4` as they really are.

#[path = "common/repo.rs"]
mod repo;

use std::process::Command;

use loreroll_core::Error;
use loreroll_core::b4::{Refusal, show_info};
use loreroll_core::git::Git;

use repo::{COVER, Repo};

#[test]
fn a_directory_outside_a_repository_is_refused() {
    let dir = tempfile::tempdir().expect("a directory");

    let refused = Git::at(dir.path()).expect_err("no repository here");

    let Error::Command { command, .. } = refused else {
        panic!("{refused}")
    };
    assert_eq!(command, "git rev-parse --show-toplevel");
}

#[test]
fn the_cover_letter_and_the_patches_are_read_from_the_branch() {
    let repo = Repo::new();
    let (base, cover) = repo.series();
    let git = repo.opened();

    let read = git
        .cover_of("b4/probe")
        .expect("the branch is asked about")
        .expect("b4 manages the branch");

    assert_eq!(read.commit, cover);
    // The letter as it goes out: the note is gone, the paragraphs stay apart.
    assert_eq!(
        read.lines,
        [
            "probe: a series",
            "",
            "The series does a thing.",
            "",
            "Signed-off-by: Probe <probe@example.org>",
        ]
    );
    assert_eq!(read.tracking.series.revision, 2);
    assert_eq!(
        read.tracking.series.change_id.as_deref(),
        Some("20261207-probe-dfecd3601f64")
    );
    assert!(read.tracking.series.prefixes.is_empty());

    let commits = git
        .commits(&format!("{cover}..b4/probe"))
        .expect("the patches are listed");
    let subjects: Vec<&str> = commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects, ["probe: add a variable", "probe: return it"]);
    assert_eq!(commits[0].author, "Probe <probe@example.org>");
    assert_eq!(commits[0].parents, [cover.as_str()]);
    assert_eq!(commits[1].parents, [commits[0].id.as_str()]);
    // The cover letter stands on the base commit.
    let alone = git
        .commits(&format!("{base}..{cover}"))
        .expect("the cover letter is listed");
    assert_eq!(alone[0].parents, [base.as_str()]);
    assert_eq!(alone[0].subject, "probe: a series");

    // A branch with no cover letter is not one b4 manages.
    assert_eq!(git.cover_of("main").expect("asked"), None);
}

#[test]
fn a_cover_letter_committed_by_someone_else_does_not_make_a_branch_managed() {
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    repo.commit("base: start");
    // Someone else's series is in the history of this branch, as when it is built on it.
    repo.git(&["checkout", "-q", "-b", "topic"]);
    let foreign = repo.commit_as(
        COVER,
        &[
            ("GIT_COMMITTER_NAME", "Someone Else"),
            ("GIT_COMMITTER_EMAIL", "someone-else@example.org"),
        ],
    );
    repo.commit("topic: build on it");

    let git = repo.opened();
    assert_eq!(git.cover_of("topic").expect("asked"), None);

    // With no address to go by, every committer's cover letter counts.
    repo.git(&["config", "--unset", "user.email"]);
    assert_eq!(git.user_email().expect("asked"), None);
    let read = git
        .cover_of("topic")
        .expect("asked")
        .expect("nothing tells the committer apart");
    assert_eq!(read.commit, foreign);
}

#[test]
fn a_branch_whose_tracking_is_damaged_names_itself() {
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/damaged"]);
    let damaged =
        "probe\n\n--- b4-submit-tracking ---\n# used internally\n{ not json\n".to_string();
    repo.commit(&damaged);

    let refused = repo
        .opened()
        .cover_of("b4/damaged")
        .expect_err("the tracking is not b4's");

    assert!(
        matches!(&refused, Error::Branch { branch, message } if branch == "b4/damaged" && message.contains("not JSON")),
        "{refused}"
    );
}

#[test]
fn b4_and_git_agree_on_what_the_branch_holds() {
    if Command::new("b4").arg("--version").output().is_err() {
        eprintln!("b4 is not installed here: nothing to compare with");
        return;
    }
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    let base = repo.commit("base: start");
    let made = repo.b4(&["-q", "prep", "-n", "probe", "-f", "main"]);
    if !made.status.success() {
        eprintln!(
            "b4 prep does not run here: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        return;
    }
    repo.write("a.c", "a\nint ret;\n");
    let _first = repo.commit("probe: add a variable");
    repo.write("a.c", "a\nint ret;\nreturn ret;\n");
    let tip = repo.commit("probe: return it");
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();

    let said = show_info(&git, "b4/probe", git.root()).expect("b4 says what the branch holds");
    let read = git
        .cover_of("b4/probe")
        .expect("asked")
        .expect("b4 manages the branch");

    assert_eq!(said.branch, "b4/probe");
    assert_eq!(said.revision, Some(read.tracking.series.revision));
    assert_eq!(said.change_id, read.tracking.series.change_id);
    assert_eq!(said.base_commit.as_deref(), Some(base.as_str()));
    assert_eq!(said.start_commit.as_deref(), Some(read.commit.as_str()));
    assert_eq!(said.end_commit.as_deref(), Some(tip.as_str()));
    assert_eq!(
        said.commits
            .iter()
            .map(|(_, subject)| subject.as_str())
            .collect::<Vec<_>>(),
        ["probe: return it", "probe: add a variable"]
    );
    assert!(said.needs_editing, "the cover letter still says EDITME");
    assert_eq!(said.cover_strategy.as_deref(), Some("commit"));
    assert!(matches!(
        show_info(&git, "main", git.root()),
        Err(Refusal::NotManaged)
    ));

    // b4 works on a branch only in a work tree without uncommitted changes, which is what a
    // person editing patches has. Git still tells.
    repo.write("a.c", "a\nuncommitted\n");
    assert!(matches!(
        show_info(&git, "b4/probe", git.root()),
        Err(Refusal::Dirty)
    ));
    assert_eq!(
        git.cover_of("b4/probe")
            .expect("asked")
            .map(|read| read.commit),
        Some(read.commit.clone())
    );
}
