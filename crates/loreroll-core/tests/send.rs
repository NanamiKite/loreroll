//! What would go out for a series, with the real git and the real `b4`, offline: the messages
//! b4 writes to be looked over, and the step that sends them — which nothing here runs, as
//! nothing automated may.

#[path = "common/repo.rs"]
mod repo;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use loreroll_core::action;
use loreroll_core::b4::Refusal;
use loreroll_core::local::{self, Series};
use loreroll_core::model::{ActionPlan, Risk};
use loreroll_core::send::{self, Sign, Whom};
use repo::Repo;

/// The cover letter as b4 keeps it: whom it goes to, and what the person signed.
const LETTER: &str = "probe: a series

The series does a thing.

To: Alice Maintainer <alice@example.org>
Cc: List A <list-a@lists.example.org>
Signed-off-by: Probe <probe@example.org>

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 2,
    \"change-id\": \"20261207-probe-dfecd3601f64\",
    \"prefixes\": []
  }
}
";

/// The cover letter of another series, as b4 keeps it.
const ANOTHER: &str = "probe: another thing

Another series.

To: Bob Maintainer <bob@example.org>
Signed-off-by: Probe <probe@example.org>

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 1,
    \"change-id\": \"20261207-probe-0123456789ab\",
    \"prefixes\": []
  }
}
";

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

/// The repository with the series on `b4/probe`, left checked out.
#[allow(clippy::expect_used)]
fn held() -> Repo {
    let repo = Repo::new();
    repo.base();
    repo.series_on(
        "b4/probe",
        LETTER,
        &["probe: add a variable", "probe: return it"],
    );
    repo.git(&["checkout", "-q", "b4/probe"]);
    repo
}

/// The repository with two series b4 manages: the one on `b4/probe`, left checked out, and
/// another on `b4/another`, from where `main` stands.
#[allow(clippy::expect_used)]
fn held_with_another() -> Repo {
    let repo = Repo::new();
    repo.base();
    repo.series_on(
        "b4/probe",
        LETTER,
        &["probe: add a variable", "probe: return it"],
    );
    repo.series_on("b4/another", ANOTHER, &["probe: another thing"]);
    repo.git(&["checkout", "-q", "b4/probe"]);
    repo
}

/// A `b4` ahead of the real one in `room`, on the path that, asked to write the messages out,
/// says so in the file `asked`; once the file `hold` is there, it goes on only when the file
/// `release` is: the messages are still to be written while the work tree is dealt with
/// elsewhere.
#[allow(clippy::expect_used)]
fn b4_held_before_writing(room: &Path, asked: &Path, hold: &Path, release: &Path) {
    let real = std::env::var_os("PATH")
        .expect("a path")
        .to_string_lossy()
        .split(':')
        .map(|dir| Path::new(dir).join("b4"))
        .find(|b4| b4.is_file())
        .expect("b4 is installed");
    let shim = room.join("b4");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\ncase \" $* \" in *' -o '*) touch '{}'; if [ -e '{}' ]; then while [ ! -e '{}' ]; do sleep 0.05; done; fi;; esac\nexec '{}' \"$@\"\n",
            asked.display(),
            hold.display(),
            release.display(),
            real.display()
        ),
    )
    .expect("the shim is written");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("the shim runs");
}

/// The series as loreroll finds it on `b4/probe`.
#[allow(clippy::expect_used)]
fn the_series(repo: &Repo) -> Series {
    local::find(&repo.opened())
        .expect("the repository is read")
        .series
        .into_iter()
        .find(|series| series.branch == "b4/probe")
        .expect("the series on b4/probe")
}

#[test]
fn b4_writes_every_message_as_it_would_go_out_and_sends_nothing() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held();
    let series = the_series(&held);
    let tip = series.tip.clone();

    let preview = send::preview(&held.opened(), &series, Sign::Not).expect("b4 writes them");

    let messages = preview.messages();
    assert_eq!(messages.len(), 3, "{messages:#?}");
    assert_eq!(
        messages
            .iter()
            .map(|message| &message.subject)
            .collect::<Vec<_>>(),
        [
            "[PATCH v2 0/2] probe: a series",
            "[PATCH v2 1/2] probe: add a variable",
            "[PATCH v2 2/2] probe: return it",
        ]
    );
    assert_eq!(messages[1].to, ["Alice Maintainer <alice@example.org>"]);
    // b4 copies the sender as well as whom the letter names.
    assert_eq!(
        messages[1].cc,
        [
            "List A <list-a@lists.example.org>",
            "Probe <probe@example.org>"
        ]
    );
    assert_eq!(messages[1].name, "0001-probe-add-a-variable.eml");

    let patch = preview
        .text(1)
        .expect("it is read")
        .expect("the patch is there");
    assert!(
        patch.starts_with("From: Probe <probe@example.org>"),
        "{patch}"
    );
    assert!(patch.contains("Subject: [PATCH v2 1/2] probe: add a variable"));
    assert!(patch.contains("diff --git a/a.c b/a.c"), "{patch}");
    assert!(
        patch.contains("+line 1 of probe: add a variable"),
        "{patch}"
    );
    assert!(preview.text(3).expect("it is read").is_none());

    let said = preview.said();
    assert!(said.contains("Would have sent 3 messages"), "{said}");

    // Nothing was sent, and nothing was made in the repository: no tag, no commit.
    let after = the_series(&held);
    assert!(after.sent.is_empty());
    assert_eq!(after.tip, tip);
    assert_eq!(held.git(&["status", "--porcelain"]), "");
}

#[test]
fn with_no_key_to_sign_with_b4_sends_nothing_unless_told_not_to_sign() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held();
    let series = the_series(&held);

    let refused = send::preview(&held.opened(), &series, Sign::AsConfigured)
        .expect_err("there is no key to sign with");
    let Refusal::Other(said) = refused else {
        panic!("{refused}")
    };
    assert!(said.contains("no key configured"), "{said}");

    send::preview(&held.opened(), &series, Sign::Not).expect("told not to sign, b4 writes them");
}

#[test]
fn a_series_with_changes_or_in_no_work_tree_is_not_sent() {
    let held = held();

    // With b4, a work tree with changes is refused before b4 is asked.
    held.write("a.c", "a\nchanged, not committed\n");
    let dirty = the_series(&held);
    assert!(dirty.dirty);
    assert!(
        matches!(
            send::preview(&held.opened(), &dirty, Sign::Not),
            Err(Refusal::Dirty)
        ),
        "{:?}",
        send::preview(&held.opened(), &dirty, Sign::Not)
    );
    assert!(
        matches!(
            send::step(&dirty, Whom::Myself, Sign::Not),
            Err(Refusal::Dirty)
        ),
        "{:?}",
        send::step(&dirty, Whom::Myself, Sign::Not)
    );

    held.git(&["checkout", "-q", "--", "a.c"]);
    held.git(&["checkout", "-q", "main"]);
    let elsewhere = the_series(&held);
    assert!(
        matches!(
            send::preview(&held.opened(), &elsewhere, Sign::Not),
            Err(Refusal::UncheckedOut)
        ),
        "{:?}",
        send::preview(&held.opened(), &elsewhere, Sign::Not)
    );
    assert!(
        matches!(
            send::step(&elsewhere, Whom::Everyone, Sign::AsConfigured),
            Err(Refusal::UncheckedOut)
        ),
        "{:?}",
        send::step(&elsewhere, Whom::Everyone, Sign::AsConfigured)
    );
}

#[test]
fn the_step_that_sends_is_shown_as_it_runs_and_never_runs_unconfirmed() {
    let held = held();
    let series = the_series(&held);

    let to_myself = send::step(&series, Whom::Myself, Sign::Not).expect("it is named");
    assert_eq!(to_myself.argv, ["b4", "send", "--reflect", "--no-sign"]);
    assert_eq!(to_myself.shown(), "b4 send --reflect --no-sign");
    assert_eq!(to_myself.cwd, held.path());
    assert_eq!(to_myself.risk, Risk::Send);
    assert_eq!(
        to_myself.summary,
        "b4 send --reflect: sends the series to you alone"
    );

    let to_everyone = send::step(&series, Whom::Everyone, Sign::AsConfigured).expect("it is named");
    assert_eq!(to_everyone.argv, ["b4", "send"]);
    assert_eq!(
        to_everyone.summary,
        "b4 send: sends the series to everyone it is addressed to"
    );

    let plan = ActionPlan {
        title: String::from("send the series"),
        steps: vec![to_myself.clone()],
    };
    assert!(plan.needs_confirm());

    // Nothing runs it but the person's answer: not the runner of steps, not a plan.
    let git = held.opened();
    let refused = action::execute(&to_myself, git.environment()).expect_err("it sends mail");
    assert!(refused.to_string().contains("sends mail"), "{refused}");
    assert!(
        action::carry_out(&plan, git.environment()).is_err(),
        "a plan sends no mail"
    );
    assert!(
        action::in_person(
            &to_everyone,
            git.environment(),
            std::process::Stdio::inherit()
        )
        .is_err(),
        "it sends mail"
    );
}

#[test]
fn a_series_is_sent_only_where_it_stands_as_it_stood_when_its_messages_were_written_out() {
    let held = held();
    let series = the_series(&held);
    let stood = send::Standing::of(&held.opened(), &series)
        .expect("the branch is checked out, without changes not committed");
    assert_eq!(stood.stands(&held.opened()), Ok(()));

    // A file b4 does not send is no change to what was written out.
    held.write("notes.txt", "not part of the series\n");
    assert_eq!(stood.stands(&held.opened()), Ok(()));
    held.git(&["clean", "-fq"]);

    // A commit lands on the branch.
    held.commit("probe: one more thing");
    assert_eq!(
        stood.stands(&held.opened()),
        Err(String::from(
            "the series changed since b4 wrote the messages out"
        ))
    );

    // Taken again, the series stands so until a change is left in the work tree.
    let series = the_series(&held);
    let stood = send::Standing::of(&held.opened(), &series)
        .expect("the branch is checked out, without changes not committed");
    assert_eq!(stood.stands(&held.opened()), Ok(()));
    held.write("a.c", "changed, not committed\n");
    assert_eq!(
        stood.stands(&held.opened()),
        Err(String::from(
            "the work tree of `b4/probe` has changes not committed since b4 wrote the messages out"
        ))
    );
    held.git(&["checkout", "-q", "--", "a.c"]);

    // The branch is gone.
    held.git(&["checkout", "-q", "main"]);
    held.git(&["branch", "-q", "-D", "b4/probe"]);
    assert_eq!(
        stood.stands(&held.opened()),
        Err(String::from(
            "the branch `b4/probe` is in the repository no longer"
        ))
    );
}

#[test]
fn a_series_stands_only_where_its_work_tree_has_its_branch_checked_out_still() {
    let held = held();
    let series = the_series(&held);
    let stood = send::Standing::of(&held.opened(), &series)
        .expect("the branch is checked out, without changes not committed");

    // Another branch, with a series of its own on it: b4 sends whichever branch the work tree
    // has checked out, so the work tree being on it is no standing of this one, with the
    // branch as it was and nothing uncommitted.
    held.git(&["checkout", "-q", "-b", "b4/another"]);
    held.commit("probe: another series");
    held.git(&["checkout", "-q", "b4/probe"]);
    assert_eq!(stood.stands(&held.opened()), Ok(()), "back on the branch");
    held.git(&["checkout", "-q", "b4/another"]);
    assert_eq!(
        stood.stands(&held.opened()),
        Err(String::from(
            "the work tree has `b4/another` checked out since b4 wrote the messages out, and not `b4/probe`"
        ))
    );

    // Detached at the very commit of the branch: on no branch.
    held.git(&["checkout", "-q", "--detach", "b4/probe"]);
    assert_eq!(
        stood.stands(&held.opened()),
        Err(String::from(
            "the work tree has no branch checked out since b4 wrote the messages out: HEAD is detached"
        ))
    );
}

#[test]
#[allow(clippy::expect_used)]
fn what_b4_wrote_with_the_work_tree_on_another_branch_is_no_preview_of_the_series() {
    if !has_b4() {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held_with_another();
    let series = the_series(&held);
    let room = tempfile::tempdir().expect("a place for what is said of b4");
    let asked = room.path().join("asked");
    let hold = room.path().join("hold");
    let release = room.path().join("release");
    b4_held_before_writing(room.path(), &asked, &hold, &release);
    let git = held.opened().setting(
        "PATH",
        format!(
            "{}:{}",
            room.path().display(),
            std::env::var("PATH").expect("a path")
        ),
    );

    // The work tree is on the other series before b4 is asked, and then on no branch at all:
    // b4 writes out whichever branch it finds there, so it is asked to write nothing.
    held.git(&["checkout", "-q", "b4/another"]);
    assert_eq!(
        send::preview(&git, &series, Sign::Not).err(),
        Some(Refusal::Other(String::from(
            "the work tree has `b4/another` checked out, and not `b4/probe`"
        )))
    );
    held.git(&["checkout", "-q", "--detach", "b4/probe"]);
    assert_eq!(
        send::preview(&git, &series, Sign::Not).err(),
        Some(Refusal::Other(String::from(
            "the work tree has no branch checked out: HEAD is detached"
        )))
    );
    assert!(!asked.exists(), "b4 was asked to write nothing out");

    // Back on the branch, b4 is asked and held before it writes: meanwhile the work tree is
    // switched to the other series, and what b4 then wrote is no preview of this one.
    held.git(&["checkout", "-q", "b4/probe"]);
    std::fs::write(&hold, b"").expect("b4 is held from now on");
    let writing = {
        let series = series.clone();
        std::thread::spawn(move || send::preview(&git, &series, Sign::Not))
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !asked.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(asked.exists(), "b4 was asked to write the messages out");
    held.git(&["checkout", "-q", "b4/another"]);
    std::fs::write(&release, b"").expect("b4 is let go");
    assert_eq!(
        writing.join().expect("b4 ends").err(),
        Some(Refusal::Other(String::from(
            "the work tree has `b4/another` checked out, and not `b4/probe`"
        )))
    );
    assert!(
        held.git(&["tag", "-l"]).trim().is_empty(),
        "no version was sent"
    );

    // Back on the branch once more: b4 is asked anew, and what it writes stands for the series.
    held.git(&["checkout", "-q", "b4/probe"]);
    let preview =
        send::preview(&held.opened(), &series, Sign::Not).expect("b4 writes the messages out");
    assert_eq!(preview.messages().len(), 3);
    assert_eq!(preview.stood().stands(&held.opened()), Ok(()));
}
