//! The series of a repository as loreroll finds them, on this machine's `git` and `b4`.

#[path = "common/repo.rs"]
mod repo;

use std::path::Path;
use std::process::Command;

use loreroll_core::b4::Refusal;
use loreroll_core::git::TRACKING;
use loreroll_core::local::{Series, Workspace, ask, find, patches};
use loreroll_core::mail::parse_mbox;
use loreroll_core::model::{DiffLineId, LineKind};
use loreroll_core::project;
use loreroll_core::series::Thread;

use repo::{COVER, Repo};

/// A cover letter commit as b4 writes it for `change-id`, on revision `revision`.
fn cover(change_id: &str, revision: u32) -> String {
    format!(
        "probe: {change_id}

A series.

Signed-off-by: Probe <probe@example.org>

{TRACKING}
# This section is used internally by b4 prep for tracking purposes.
{{
  \"series\": {{
    \"revision\": {revision},
    \"change-id\": \"{change_id}\",
    \"prefixes\": []
  }}
}}
"
    )
}

fn named(found: &Workspace) -> Vec<&str> {
    found
        .series
        .iter()
        .map(|series| series.branch.as_str())
        .collect()
}

fn series<'a>(found: &'a Workspace, branch: &str) -> &'a Series {
    found
        .series
        .iter()
        .find(|series| series.branch == branch)
        .unwrap_or_else(|| panic!("{branch} is not among {:?}", named(found)))
}

fn subjects(series: &Series) -> Vec<&str> {
    series
        .patches
        .iter()
        .map(|patch| patch.subject.as_str())
        .collect()
}

fn has_b4() -> bool {
    Command::new("b4")
        .arg("--version")
        .output()
        .is_ok_and(|said| said.status.success())
}

#[test]
fn the_series_on_the_branches_are_found_without_asking_b4() {
    let repo = Repo::new();
    let base = repo.base();
    let first = repo.series_on("b4/a", COVER, &["a: one", "a: two"]);
    let second = repo.series_on(
        "b4/b",
        &cover("20261207-probe-000000000002", 1),
        &["b: one"],
    );
    // b4 manages a branch whatever it is called.
    let bare = repo.series_on(
        "topic",
        &cover("20261207-probe-000000000003", 3),
        &["t: one"],
    );

    let found = find(&repo.opened()).expect("the branches are read");

    let top = std::fs::canonicalize(repo.path()).expect("the path of the repository");
    assert_eq!(found.root, top);
    assert_eq!(found.current.as_deref(), Some("main"));
    assert!(found.unreadable.is_empty());
    let mut branches = named(&found);
    branches.sort_unstable();
    assert_eq!(branches, ["b4/a", "b4/b", "topic"]);

    let a = series(&found, "b4/a");
    assert_eq!(a.cover.commit, first);
    assert_eq!(
        a.cover.tracking.series.change_id.as_deref(),
        Some("20261207-probe-dfecd3601f64")
    );
    assert_eq!(a.base_commit.as_deref(), Some(base.as_str()));
    assert_eq!(a.tip, repo.git(&["rev-parse", "b4/a"]));
    assert_eq!(subjects(a), ["a: one", "a: two"]);
    assert_eq!((a.worktree.as_deref(), a.dirty), (None, false));
    assert!(a.sent.is_empty());
    assert!(a.said.is_none() && a.unsaid.is_none());

    let b = series(&found, "b4/b");
    assert_eq!(b.cover.commit, second);
    assert_eq!(subjects(b), ["b: one"]);
    // b4 manages a branch whatever it is called.
    let topic = series(&found, "topic");
    assert_eq!(topic.cover.commit, bare);
    assert_eq!(topic.cover.tracking.series.revision, 3);
    assert_eq!(subjects(topic), ["t: one"]);
}

#[test]
fn the_series_last_committed_to_comes_first() {
    let repo = Repo::new();
    repo.base();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("the clock is after 1970");
    let days_ago = |days: u64| format!("{} +0000", now.as_secs() - days * 24 * 60 * 60);
    let (early, late) = (days_ago(10), days_ago(5));
    let early = [("GIT_COMMITTER_DATE", early.as_str())];
    let late = [("GIT_COMMITTER_DATE", late.as_str())];
    repo.git(&["checkout", "-q", "-b", "b4/old"]);
    repo.commit_as(COVER, &early);
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["checkout", "-q", "-b", "b4/new"]);
    repo.commit_as(COVER, &late);
    repo.git(&["checkout", "-q", "main"]);

    let found = find(&repo.opened()).expect("the branches are read");

    assert_eq!(named(&found), ["b4/new", "b4/old"]);
}

#[test]
fn a_dirty_work_tree_is_named_and_hides_nothing() {
    let repo = Repo::new();
    repo.base();
    repo.series_on("b4/a", COVER, &["a: one"]);
    repo.git(&["checkout", "-q", "b4/a"]);
    repo.write("a.c", "a\nbeing edited\n");

    let found = find(&repo.opened()).expect("the branches are read");

    let a = series(&found, "b4/a");
    let top = std::fs::canonicalize(repo.path()).expect("the path of the repository");
    assert_eq!(a.worktree.as_deref(), Some(top.as_path()));
    assert!(a.dirty);
    assert_eq!(subjects(a), ["a: one"]);
    assert_eq!(found.current.as_deref(), Some("b4/a"));
}

#[test]
fn a_branch_checked_out_in_another_work_tree_is_found_with_it() {
    let repo = Repo::new();
    repo.base();
    repo.series_on("b4/b", COVER, &["b: one"]);
    let elsewhere = repo.path().join("elsewhere");
    let elsewhere = elsewhere.to_str().expect("a path");
    repo.git(&["worktree", "add", "-q", elsewhere, "b4/b"]);
    std::fs::write(Path::new(elsewhere).join("a.c"), "a\nuncommitted\n")
        .expect("the file is written");

    let found = find(&repo.opened()).expect("the branches are read");

    let b = series(&found, "b4/b");
    let elsewhere = std::fs::canonicalize(elsewhere).expect("the path of the work tree");
    assert_eq!(b.worktree.as_deref(), Some(elsewhere.as_path()));
    assert!(b.dirty);
    assert_eq!(subjects(b), ["b: one"]);
    // `main` is checked out in the work tree loreroll was started in, which holds no series.
    assert_eq!(found.current.as_deref(), Some("main"));
}

#[test]
fn a_branch_whose_tracking_is_damaged_is_reported_and_the_others_kept() {
    let repo = Repo::new();
    repo.base();
    repo.series_on("b4/fine", COVER, &["f: one"]);
    repo.git(&["checkout", "-q", "-b", "b4/damaged"]);
    repo.commit("probe\n\n--- b4-submit-tracking ---\n# used internally\n{ not json\n");
    repo.git(&["checkout", "-q", "main"]);

    let found = find(&repo.opened()).expect("the branches are read");

    assert_eq!(named(&found), ["b4/fine"]);
    assert_eq!(found.unreadable.len(), 1);
    let unreadable = &found.unreadable[0];
    assert_eq!(unreadable.branch, "b4/damaged");
    assert!(
        unreadable.reason.contains("not JSON"),
        "{}",
        unreadable.reason
    );
}

#[test]
fn the_versions_sent_are_read_from_the_tags_b4_made() {
    let repo = Repo::new();
    repo.base();
    let change_id = "20261207-probe-dfecd3601f64";
    let letter = repo.series_on("b4/a", COVER, &["a: one"]);
    let as_sent = format!(
        "[PATCH 0/1] probe: a series

The series.

base-commit: 44fb5826
change-id: {change_id}
"
    );
    repo.git(&[
        "tag",
        "-a",
        &format!("sent/{change_id}-v1"),
        "-m",
        &as_sent,
        &letter,
    ]);
    // Another series, sent and tagged without a letter.
    repo.git(&["tag", "sent/20240101-other-000000000001-v3", &letter]);

    let found = find(&repo.opened()).expect("the branches are read");

    let sent = &series(&found, "b4/a").sent;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        (sent[0].version, sent[0].tag.as_str()),
        (1, "sent/20261207-probe-dfecd3601f64-v1")
    );
    assert_eq!(sent[0].commit, letter);
    assert_eq!(sent[0].base_commit.as_deref(), Some("44fb5826"));
    assert_eq!(
        sent[0].letter,
        [
            "[PATCH 0/1] probe: a series",
            "",
            "The series.",
            "",
            "base-commit: 44fb5826",
            &format!("change-id: {change_id}"),
        ]
    );
}

#[test]
fn b4_is_asked_only_for_what_it_alone_knows() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask");
        return;
    }
    let repo = Repo::new();
    let base = repo.base();
    let made = repo.b4(&["-q", "prep", "-n", "probe", "-f", "main"]);
    if !made.status.success() {
        eprintln!(
            "b4 prep does not run here: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        return;
    }
    repo.write("a.c", "a\nint ret;\n");
    let tip = repo.commit("probe: add a variable");
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();

    let mut found = find(&git).expect("the branches are read");
    let probe = found
        .series
        .iter_mut()
        .find(|series| series.branch == "b4/probe")
        .expect("the branch b4 made");
    // What b4 alone knows is not known yet.
    assert!(probe.said.is_none() && probe.unsaid.is_none());
    ask(&git, probe).expect("b4 says what the branch holds");
    let said = probe.said.as_ref().expect("b4 said");
    assert_eq!(said.base_commit.as_deref(), Some(base.as_str()));
    assert_eq!(subjects(probe), ["probe: add a variable"]);
    assert_eq!(probe.tip, tip);
    assert!(probe.unsaid.is_none());

    // The work tree has uncommitted changes: b4 says nothing, and the reason stays with the
    // series. What git told still stands.
    repo.write("a.c", "a\nuncommitted\n");
    assert!(matches!(ask(&git, probe), Err(Refusal::Dirty)));
    let unsaid = probe.unsaid.as_deref().expect("why b4 said nothing");
    assert!(unsaid.contains("uncommitted changes"), "{unsaid}");
    assert!(probe.said.is_none());
    assert_eq!(subjects(probe), ["probe: add a variable"]);
}

#[test]
fn a_series_whose_letter_is_the_last_commit_is_completed_by_b4() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask");
        return;
    }
    let repo = Repo::new();
    let base = repo.base();
    // b4 keeps the letter as the last commit of the series where that is configured.
    repo.git(&["checkout", "-q", "-b", "b4/tip"]);
    repo.write("a.c", "a\nint ret;\n");
    repo.commit("tip: add a variable");
    repo.write("a.c", "a\nint ret;\nreturn ret;\n");
    repo.commit("tip: return it");
    // b4 reads from the tracking the branch the series is made against.
    let tracked = COVER.replace(
        "\"prefixes\": []",
        "\"base-branch\": \"main\",\n    \"prefixes\": []",
    );
    let letter = repo.commit(&tracked);
    repo.git(&[
        "config",
        "branch.b4/tip.b4-prep-cover-strategy",
        "tip-commit",
    ]);
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();

    let mut found = find(&git).expect("the branches are read");
    let tip = found
        .series
        .iter_mut()
        .find(|series| series.branch == "b4/tip")
        .expect("the branch is found by its letter");
    assert_eq!(tip.cover.commit, letter);
    // Where such a series starts is for b4 to say: git is told the letter is its last commit,
    // not its first.
    assert!(tip.patches.is_empty() && tip.base_commit.is_none());

    ask(&git, tip).expect("b4 says what the branch holds");

    assert_eq!(subjects(tip), ["tip: add a variable", "tip: return it"]);
    assert_eq!(tip.base_commit.as_deref(), Some(base.as_str()));
}

#[test]
fn a_commit_is_read_as_the_patch_that_was_sent_of_it() {
    let repo = Repo::new();
    repo.base();
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.write("a.c", "a\nint ret;\n");
    let commit = repo.commit(
        "probe: add a variable\n\nThe variable is returned in the next patch.\n\n---\nA note kept while the series is edited.\n",
    );
    // A commit that changes nothing.
    repo.commit("probe: say nothing\n\nSays nothing.\n");
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();

    let local = patches(
        &git,
        &git.commits("main..b4/probe").expect("the commits are read"),
    )
    .expect("the patches are read");

    assert_eq!(local.len(), 2);
    let patch = &local[0];
    assert_eq!(patch.commit, commit);
    assert_eq!(patch.subject, "probe: add a variable");
    assert_eq!(
        patch.message,
        ["The variable is returned in the next patch."]
    );
    assert_eq!(patch.notes, ["A note kept while the series is edited."]);
    let [file] = &patch.files[..] else {
        panic!("one file is changed: {:?}", patch.files)
    };
    assert_eq!(file.path, "a.c");
    let [hunk] = &file.hunks[..] else {
        panic!("one hunk changes it: {:?}", file.hunks)
    };
    let lines: Vec<(&str, u32)> = hunk
        .lines
        .iter()
        .map(|line| {
            let sigil = match line.kind {
                LineKind::Context => " ",
                LineKind::Added => "+",
                LineKind::Removed => "-",
            };
            (sigil, line.id.get())
        })
        .collect();
    assert_eq!(
        hunk.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        ["a", "int ret;"]
    );
    assert_eq!(lines, [(" ", 0), ("+", 1)]);
    assert_eq!(local[1].message, ["Says nothing."]);
    assert!(local[1].files.is_empty() && local[1].patch_id.is_none());

    // The patch as it is mailed is known for this commit by its patch-id alone.
    let mail = repo.git(&["format-patch", "--stdout", "-1", &commit]);
    let thread = Thread::new(parse_mbox(mail.as_bytes()).expect("the mail is read"))
        .expect("the thread is read");
    let mut next_id = DiffLineId::FIRST;
    let sent = thread.build_series(&mut next_id);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].patches.len(), 1);
    // The mail carries what stands under `---` in the commit first, and a diffstat after it.
    assert_eq!(
        sent[0].patches[0].notes[0],
        "A note kept while the series is edited."
    );
    let ids = project::patch_ids(&git, &sent[0]).expect("the patch-ids are read");
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0], patch.patch_id);
    assert!(ids[0].is_some());
}

#[test]
fn a_patch_that_moved_with_a_rebase_is_still_the_same_patch() {
    let repo = Repo::new();
    let base: String = (1..=30).map(|n| format!("l{n}\n")).collect();
    repo.write("a.c", &base);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.write("a.c", &base.replace("l20\n", "L20\n"));
    let commit = repo.commit("probe: rename the twentieth line");
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();
    let read = |branch: &str| {
        patches(
            &git,
            &git.commits(&format!("main..{branch}"))
                .expect("the commits are read"),
        )
        .expect("the patches are read")
        .remove(0)
    };
    let before = read("b4/probe");

    // Work went in above the change.
    let above: String = (1..=5).map(|n| format!("n{n}\n")).collect();
    repo.write("a.c", &format!("{above}{base}"));
    repo.commit("base: more above");
    repo.git(&["checkout", "-q", "b4/probe"]);
    repo.git(&["rebase", "-q", "main"]);
    let rebased = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["checkout", "-q", "main"]);
    let after = read("b4/probe");

    assert_ne!(commit, rebased);
    assert_eq!(after.commit, rebased);
    assert_eq!(before.files[0].hunks[0].new_start, 17);
    assert_eq!(after.files[0].hunks[0].new_start, 22);
    assert_eq!(before.patch_id, after.patch_id);
    assert!(before.patch_id.is_some());
}

#[test]
fn a_work_tree_whose_directory_was_removed_hides_no_series() {
    let repo = Repo::new();
    repo.base();
    repo.series_on("b4/a", COVER, &["a: one"]);
    repo.series_on(
        "b4/b",
        &cover("20261207-probe-000000000002", 1),
        &["b: one"],
    );
    let gone = repo.path().join("gone");
    let gone = gone.to_str().expect("a path");
    repo.git(&["worktree", "add", "-q", gone, "b4/b"]);
    // Taken away without `git worktree remove`: git goes on listing the work tree, as one
    // to prune.
    std::fs::remove_dir_all(gone).expect("the directory is removed");

    let found = find(&repo.opened()).expect("the branches are read");

    let mut branches = named(&found);
    branches.sort_unstable();
    assert_eq!(branches, ["b4/a", "b4/b"]);
    let b = series(&found, "b4/b");
    assert_eq!((b.worktree.as_ref(), b.dirty), (None, false));
    assert_eq!(subjects(b), ["b: one"]);
}

#[test]
fn b4_is_asked_in_the_work_tree_of_the_series_not_in_the_one_loreroll_started_in() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask");
        return;
    }
    let repo = Repo::new();
    repo.base();
    repo.git(&["checkout", "-q", "-b", "b4/tip"]);
    repo.write("a.c", "a\nint ret;\n");
    repo.commit("tip: add a variable");
    let tracked = COVER.replace(
        "\"prefixes\": []",
        "\"base-branch\": \"main\",\n    \"prefixes\": []",
    );
    repo.commit(&tracked);
    repo.git(&[
        "config",
        "branch.b4/tip.b4-prep-cover-strategy",
        "tip-commit",
    ]);
    repo.git(&["checkout", "-q", "main"]);
    let elsewhere = repo.path().join("elsewhere");
    let elsewhere = elsewhere.to_str().expect("a path");
    repo.git(&["worktree", "add", "-q", elsewhere, "b4/tip"]);
    // The work tree loreroll is started in has changes not committed. The one of the series
    // has none, and that is the one b4 looks at.
    repo.write("a.c", "a\nbeing edited\n");

    let git = repo.opened();
    let mut found = find(&git).expect("the branches are read");
    let tip = found
        .series
        .iter_mut()
        .find(|series| series.branch == "b4/tip")
        .expect("the branch is found by its letter");
    let elsewhere = std::fs::canonicalize(elsewhere).expect("the path of the work tree");
    assert_eq!(tip.worktree.as_deref(), Some(elsewhere.as_path()));
    assert!(!tip.dirty);
    assert!(!tip.patches_known());

    ask(&git, tip).expect("b4 says what the branch holds");

    assert_eq!(subjects(tip), ["tip: add a variable"]);
    assert!(tip.patches_known());
}

#[test]
fn a_letter_that_is_the_first_commit_of_its_branch_makes_an_empty_series_known() {
    let repo = Repo::new();
    repo.base();
    // The letter is the root of the branch: nothing is before it, and nothing after it yet.
    repo.git(&["checkout", "-q", "--orphan", "b4/root"]);
    repo.commit(COVER);
    repo.git(&["checkout", "-q", "main"]);

    let found = find(&repo.opened()).expect("the branches are read");

    let root = series(&found, "b4/root");
    assert_eq!(root.base_commit, None);
    assert!(root.patches.is_empty());
    assert!(
        root.patches_known(),
        "where the series starts is no question: the letter is its first commit"
    );
}
