//! What is done about a series before it is sent, with the real git and the real `b4`, both
//! offline: what the checker said of each patch, and how a finding is fixed by hand, in the
//! patch as the checker saw it.

#[path = "common/repo.rs"]
mod repo;

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use loreroll_core::action;
use loreroll_core::b4::Refusal;
use loreroll_core::checks::{Checked, Counted, Finding, Level, Verdict};
use loreroll_core::local::{self, Series};
use loreroll_core::model::Risk;
use loreroll_core::preflight::{self, NotStopped};
use repo::{COVER, Repo};
use tempfile::TempDir;

/// Whether `b4` is installed here.
#[allow(clippy::expect_used)]
fn has_b4() -> bool {
    Command::new("b4")
        .args(["--version"])
        .output()
        .expect("b4 is looked for")
        .status
        .success()
}

const BASE: &str = "a\nb\nc\nd\ne\nf\n";
/// What the first patch makes of line 3.
const DECLARED: &str = "a\nb\nint ret; // the result\nd\ne\nf\n";
/// What the second patch makes of line 5.
const RETURNED: &str = "a\nb\nint ret; // the result\nd\nreturn ret;\nf\n";
/// What the third patch makes of the file: a blank line before the return.
const SPACED: &str = "a\nb\nint ret; // the result\nd\n\nreturn ret;\nf\n";
/// What the first patch is once its line 3 is fixed.
const FIXED: &str = "a\nb\nint ret; /* the result */\nd\ne\nf\n";
const SUBJECTS: &str =
    "probe: leave a blank line\nprobe: return it\nprobe: add a variable\nprobe: a series";

/// A repository with three patches on `b4/probe`, left checked out, and the series as loreroll
/// finds it. The first adds a variable on line 3, the second returns it on line 5, and the
/// third leaves a blank line above the return. When `checked` is set, b4 is told to run a
/// checker of its own, which says of the first patch an error on line 3 and a warning on line
/// 5, and of the second a warning on line 5.
struct Held {
    repo: Repo,
    series: Series,
    /// Where the checker b4 runs is written, outside the repository. It is kept so that the
    /// checker is there for as long as b4 is asked.
    #[allow(dead_code)]
    checker: TempDir,
}

#[allow(clippy::expect_used)]
fn held(checked: bool) -> Held {
    let repo = Repo::new();
    repo.write("a.c", BASE);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.commit(COVER);
    repo.write("a.c", DECLARED);
    repo.commit("probe: add a variable");
    repo.write("a.c", RETURNED);
    repo.commit("probe: return it");
    repo.write("a.c", SPACED);
    repo.commit("probe: leave a blank line");
    let checker = tempfile::tempdir().expect("a place for the checker");
    if checked {
        let script = checker.path().join("check");
        std::fs::write(
            &script,
            "#!/bin/sh
# Says of a patch what checkpatch would of it.
patch=$(cat)
case \"$patch\" in
\t*\"add a variable\"*)
\t\techo 'a.c:3: ERROR: do not use C99 // comments'
\t\techo 'a.c:5: WARNING: missing a blank line after declarations'
\t\t;;
\t*\"return it\"*)
\t\techo 'a.c:5: WARNING: please, no spaces at the start of a line'
\t\t;;
esac
",
        )
        .expect("the checker is written");
        let mut right = std::fs::metadata(&script)
            .expect("the checker is there")
            .permissions();
        right.set_mode(0o755);
        std::fs::set_permissions(&script, right).expect("the checker can be run");
        repo.git(&[
            "config",
            "b4.prep-perpatch-check-cmd",
            &script.display().to_string(),
        ]);
    }
    Held {
        series: the_series(&repo),
        repo,
        checker,
    }
}

/// The series as loreroll finds it on `b4/probe`.
#[allow(clippy::expect_used)]
fn the_series(repo: &Repo) -> Series {
    local::find(&repo.opened())
        .expect("the repository is read")
        .series
        .remove(0)
}

impl Held {
    /// What each patch of the series has in `a.c`, oldest first.
    fn files(&self) -> Vec<String> {
        self.series
            .patches
            .iter()
            .map(|patch| self.repo.git(&["show", &format!("{}:a.c", patch.id)]))
            .collect()
    }

    /// The subjects of the last four commits of the branch, newest first.
    fn subjects(&self) -> String {
        self.repo.git(&["log", "--format=%s", "-4", "b4/probe"])
    }

    /// Whether the branch is checked out again, with nothing left in the work tree that its
    /// commits track.
    fn back_on_the_branch(&self) -> bool {
        let status = self
            .repo
            .git(&["status", "--short", "--branch", "--untracked-files=no"]);
        status == "## b4/probe"
    }
}

/// The finding a checker writes as `file:line: LEVEL: message`.
fn finding(line: Option<u32>, level: Level, message: &str) -> Finding {
    Finding {
        level,
        checker: String::from("check"),
        file: Some(String::from("a.c")),
        line,
        message: format!("{}: {message}", format!("{level:?}").to_uppercase()),
    }
}

#[test]
fn b4_says_what_the_checker_said_of_each_patch_and_ends_well_whatever_it_found() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held(true);

    let checks = preflight::check(&held.repo.opened(), &held.series).expect("b4 checks");

    assert_eq!(
        checks.patches,
        vec![
            Checked {
                commit: held.series.patches[0].id[..12].to_string(),
                subject: String::from("probe: add a variable"),
                findings: vec![
                    finding(Some(3), Level::Error, "do not use C99 // comments"),
                    finding(
                        Some(5),
                        Level::Warning,
                        "missing a blank line after declarations"
                    ),
                ],
            },
            Checked {
                commit: held.series.patches[1].id[..12].to_string(),
                subject: String::from("probe: return it"),
                findings: vec![finding(
                    Some(5),
                    Level::Warning,
                    "please, no spaces at the start of a line"
                )],
            },
            Checked {
                commit: held.series.patches[2].id[..12].to_string(),
                subject: String::from("probe: leave a blank line"),
                findings: Vec::new(),
            },
        ]
    );
    assert_eq!(
        checks
            .patches
            .iter()
            .map(Checked::verdict)
            .collect::<Vec<_>>(),
        vec![Verdict::Fail, Verdict::Warn, Verdict::Pass]
    );
    assert_eq!(
        checks.counted,
        Some(Counted {
            passed: 1,
            warnings: 2,
            errors: 1
        })
    );
    assert!(checks.complaint().is_none());
}

#[test]
fn b4_refuses_to_check_a_work_tree_with_changes() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held(true);
    held.repo.write("a.c", &format!("{SPACED}// changed\n"));

    let refused = preflight::check(&held.repo.opened(), &held.series).expect_err("b4 refuses");

    assert!(matches!(refused, Refusal::Dirty), "{refused}");
}

#[test]
fn with_no_checker_to_run_b4_says_so() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held(false);

    let refused = preflight::check(&held.repo.opened(), &held.series).expect_err("b4 refuses");

    assert!(
        matches!(&refused, Refusal::Other(said) if said.contains("Not able to find checkpatch")),
        "{refused}"
    );
}

#[test]
fn the_patch_a_finding_is_about_is_stopped_at_with_the_line_where_the_finding_says() {
    let held = held(false);
    let git = held.repo.opened();
    let editor = ["editor", "--wait"].map(String::from);
    let stop_at = |series: &Series, patch: usize, line: Option<u32>| {
        preflight::stop_at(
            &git,
            series,
            patch,
            &finding(line, Level::Error, "do not use C99 // comments"),
            &editor,
        )
    };

    let fix = stop_at(&held.series, 0, Some(3)).expect("it is stopped at");
    assert_eq!(
        fix.stop.argv,
        [
            "git",
            "checkout",
            "--quiet",
            "--detach",
            held.series.patches[0].id.as_str()
        ]
    );
    assert_eq!(
        fix.open.argv,
        [
            "editor",
            "--wait",
            "+3",
            held.repo.path().join("a.c").display().to_string().as_str()
        ]
    );
    assert_eq!(fix.open.cwd, held.repo.path());
    assert_eq!(fix.open.risk, Risk::LocalMutate);
    // The second patch has its line 5 where it says, and not where the third moved it.
    assert_eq!(
        stop_at(&held.series, 1, Some(5))
            .expect("stopped")
            .open
            .argv[2],
        "+5"
    );
}

#[test]
fn a_patch_is_not_stopped_at_for_a_finding_that_opens_nothing_or_while_something_is_uncommitted() {
    let held = held(false);
    let git = held.repo.opened();
    let editor = [String::from("editor")];
    let stop_at = |series: &Series, patch: usize| {
        preflight::stop_at(
            &git,
            series,
            patch,
            &finding(Some(3), Level::Error, "do not use C99 // comments"),
            &editor,
        )
    };

    assert!(matches!(
        preflight::stop_at(
            &git,
            &held.series,
            0,
            &finding(None, Level::Warning, "the whole patch"),
            &editor
        ),
        Err(NotStopped::NoPlace)
    ));
    assert_eq!(
        stop_at(&held.series, 9)
            .expect_err("no such patch")
            .to_string(),
        "b4/probe: has no patch number 9"
    );

    // A file no commit tracks is nobody's to fold: it stops nothing, and is left as it is.
    held.repo.write("notes.txt", "scratch\n");
    stop_at(&held.series, 0).expect("a file no commit tracks stops nothing");
    // What is staged, though, would end up in the patch.
    held.repo.git(&["add", "notes.txt"]);
    let refused = stop_at(&held.series, 0).expect_err("something is staged");
    assert!(
        matches!(&refused, NotStopped::Dirty(what) if what == "notes.txt"),
        "{refused}"
    );
    held.repo.git(&["reset", "-q", "--hard", "HEAD"]);

    held.repo.git(&["checkout", "-q", "main"]);
    let elsewhere = the_series(&held.repo);
    assert!(
        matches!(stop_at(&elsewhere, 0), Err(NotStopped::UncheckedOut)),
        "{:?}",
        stop_at(&elsewhere, 0)
    );
}

#[test]
fn what_the_editor_leaves_is_folded_into_the_patch_and_the_rest_put_back_on_top() {
    let held = held(false);
    let git = held.repo.opened();
    let editor = [String::from("editor")];
    let fix = preflight::stop_at(
        &git,
        &held.series,
        0,
        &finding(Some(3), Level::Error, "do not use C99 // comments"),
        &editor,
    )
    .expect("it is stopped at");
    let patch = held.series.patches[0].id.clone();

    // The first patch is checked out as the checker saw it.
    assert_eq!(
        action::execute(&fix.stop, git.environment())
            .expect("git runs")
            .status,
        Some(0)
    );
    assert_eq!(
        held.repo.git(&["show", "HEAD:a.c"]),
        DECLARED.trim_end(),
        "{}",
        held.repo.git(&["status", "--short", "--branch"])
    );
    held.repo.write("a.c", FIXED);
    // The editor leaves a backup of its own behind: no commit tracks it, and it is not
    // folded in.
    held.repo.write("a.c~", DECLARED);

    let resume = fix.resume(&git).expect("the plan is made");
    assert!(resume.needs_confirm());
    assert!(
        resume
            .title
            .ends_with("; left as found, tracked by no commit: a.c~"),
        "{}",
        resume.title
    );
    let steps: Vec<&[String]> = resume
        .steps
        .iter()
        .map(|step| step.argv.as_slice())
        .collect();
    assert_eq!(steps[0], ["git", "add", "--update"]);
    assert_eq!(
        steps[1],
        ["git", "commit", "--quiet", "--amend", "--no-edit"]
    );
    assert_eq!(
        steps[2],
        [
            "git",
            "rebase",
            "--onto",
            "HEAD",
            "--end-of-options",
            patch.as_str(),
            "b4/probe"
        ]
    );
    assert_eq!(
        action::carry_out(&resume, git.environment()).expect("git runs"),
        None,
        "{}",
        held.repo.git(&["status"])
    );

    let held = Held {
        series: the_series(&held.repo),
        ..held
    };
    assert_eq!(held.subjects(), SUBJECTS);
    assert!(held.back_on_the_branch());
    assert_eq!(
        held.files(),
        [
            FIXED,
            "a\nb\nint ret; /* the result */\nd\nreturn ret;\nf\n",
            "a\nb\nint ret; /* the result */\nd\n\nreturn ret;\nf\n",
        ]
        .map(|file| file.trim_end().to_string())
    );
    assert!(!held.series.dirty);
    // The backup is where the editor left it, in no patch, and makes the series no dirtier.
    assert_eq!(
        held.repo
            .git(&["ls-files", "--others", "--exclude-standard"]),
        "a.c~"
    );
    assert_eq!(held.repo.git(&["ls-files", "a.c~"]), "");
    std::fs::remove_file(held.repo.path().join("a.c~")).expect("the backup is cleared away");

    // The last patch needs nothing put back on top of it.
    let fix = preflight::stop_at(
        &git,
        &held.series,
        2,
        &finding(Some(6), Level::Warning, "please, no spaces"),
        &editor,
    )
    .expect("it is stopped at");
    let last = held.series.patches[2].id.clone();
    action::execute(&fix.stop, git.environment()).expect("git runs");
    held.repo.write(
        "a.c",
        "a\nb\nint ret; /* the result */\nd\n\n\treturn ret;\nf\n",
    );
    let resume = fix.resume(&git).expect("the plan is made");
    assert_eq!(
        resume.steps[2].argv,
        [
            "git",
            "rebase",
            "--onto",
            "HEAD",
            "--end-of-options",
            last.as_str(),
            "b4/probe"
        ]
    );
    assert_eq!(
        action::carry_out(&resume, git.environment()).expect("git runs"),
        None
    );
    let held = Held {
        series: the_series(&held.repo),
        ..held
    };
    assert_eq!(held.subjects(), SUBJECTS);
    assert!(held.back_on_the_branch());
    assert_eq!(
        held.repo
            .git(&["show", &format!("{}:a.c", held.series.tip)]),
        "a\nb\nint ret; /* the result */\nd\n\n\treturn ret;\nf\n".trim_end()
    );
}

#[test]
fn with_nothing_left_the_branch_is_checked_out_again_as_it_was() {
    let held = held(false);
    let git = held.repo.opened();
    let editor = [String::from("editor")];
    let fix = preflight::stop_at(
        &git,
        &held.series,
        1,
        &finding(Some(5), Level::Warning, "please, no spaces"),
        &editor,
    )
    .expect("it is stopped at");
    let tip = held.series.tip.clone();

    action::execute(&fix.stop, git.environment()).expect("git runs");
    assert!(!held.back_on_the_branch());
    // The editor changed nothing and left a backup of its own: nothing is folded, and the
    // backup stays.
    held.repo.write("a.c~", "a backup\n");

    let resume = fix.resume(&git).expect("the plan is made");
    assert_eq!(
        resume.title,
        "back to `b4/probe`, the patch as it was; left as found, tracked by no commit: a.c~"
    );
    assert_eq!(
        resume
            .steps
            .iter()
            .map(|step| step.argv.clone())
            .collect::<Vec<_>>(),
        vec![vec![
            String::from("git"),
            String::from("checkout"),
            String::from("--quiet"),
            String::from("--end-of-options"),
            String::from("b4/probe")
        ]]
    );
    assert_eq!(
        action::carry_out(&resume, git.environment()).expect("git runs"),
        None
    );

    let back = the_series(&held.repo);
    assert_eq!(back.tip, tip);
    assert!(held.back_on_the_branch());
    assert!(
        held.repo.path().join("a.c~").exists(),
        "the backup stays where the editor left it"
    );
}

#[test]
fn a_fix_that_meets_a_later_patch_stops_and_what_git_said_comes_back() {
    let held = held(false);
    let git = held.repo.opened();
    let editor = [String::from("editor")];
    let fix = preflight::stop_at(
        &git,
        &held.series,
        0,
        &finding(Some(3), Level::Error, "do not use C99 // comments"),
        &editor,
    )
    .expect("it is stopped at");

    // The fix also changes line 5, which the second patch changes its own way.
    action::execute(&fix.stop, git.environment()).expect("git runs");
    held.repo
        .write("a.c", "a\nb\nint ret; /* the result */\nd\ne = 1;\nf\n");
    let resume = fix.resume(&git).expect("the plan is made");

    let said = action::carry_out(&resume, git.environment())
        .expect("git runs")
        .expect("the rebase stopped");

    assert_eq!(said.status, Some(1));
    let said = format!("{}{}", said.stdout(), said.stderr());
    assert!(
        said.contains("CONFLICT (content): Merge conflict in a.c"),
        "{said}"
    );
    // The branch is as it was until the person finishes or undoes the rebase.
    assert_eq!(held.subjects(), SUBJECTS);
    held.repo.git(&["rebase", "--abort"]);
    assert_eq!(held.subjects(), SUBJECTS);
    assert!(held.back_on_the_branch());
}
