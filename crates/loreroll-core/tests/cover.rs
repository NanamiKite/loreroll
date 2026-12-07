//! The cover letter of a series with the real git and the real `b4`, offline: whom the letter
//! names, what b4 collects into it, and how it is written back as marked.

#[path = "common/repo.rs"]
mod repo;

use std::process::Command;

use loreroll_core::action;
use loreroll_core::b4::Refusal;
use loreroll_core::cover::{self, Recipient, Tag};
use loreroll_core::local::{self, Series};
use repo::Repo;

/// The cover letter as b4 keeps it: a note to the person writing it, whom it goes to, and
/// what the review and the person signed.
const LETTER: &str = "probe: a series

The series does a thing.

# A note to the person writing it.

To: Alice Maintainer <alice@example.org>
Cc: List A <list-a@lists.example.org>
Reviewed-by: Rev <rev@example.org>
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

/// The series as loreroll finds it on `b4/probe`.
#[allow(clippy::expect_used)]
fn the_series(repo: &Repo) -> Series {
    local::find(&repo.opened())
        .expect("the repository is read")
        .series
        .remove(0)
}

/// The addresses the letter names under `tag`.
fn addressed(series: &Series, tag: Tag) -> Vec<String> {
    let mut addresses: Vec<String> = cover::recipients(series)
        .into_iter()
        .filter(|recipient| recipient.tag == tag)
        .map(|recipient| recipient.address)
        .collect();
    addresses.sort();
    addresses
}

/// What the cover letter's commit says, the tracking under it included.
fn said_of_cover(repo: &Repo, series: &Series) -> String {
    repo.git(&["show", "-s", "--format=%B", &series.cover.commit])
}

#[test]
fn the_recipients_are_whom_the_letter_names_as_it_goes_out() {
    let held = held();
    let series = the_series(&held);

    assert_eq!(
        cover::recipients(&series),
        vec![
            Recipient {
                tag: Tag::To,
                address: String::from("Alice Maintainer <alice@example.org>"),
            },
            Recipient {
                tag: Tag::Cc,
                address: String::from("List A <list-a@lists.example.org>"),
            },
        ]
    );
    assert_eq!(
        serde_json::to_string(&cover::recipients(&series)).expect("it is written"),
        concat!(
            r#"[{"tag":"to","address":"Alice Maintainer <alice@example.org>"},"#,
            r#"{"tag":"cc","address":"List A <list-a@lists.example.org>"}]"#,
        )
    );
}

#[test]
fn b4_collects_into_the_letter_what_the_series_is_configured_to_go_to() {
    if !has_b4() {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let held = held();
    let git = held.opened();
    let series = the_series(&held);
    held.git(&[
        "config",
        "b4.send-series-to",
        "Series List <series@example.org>",
    ]);
    held.git(&["config", "b4.send-series-cc", "dev@example.org"]);

    let plan = cover::collect(&series).expect("the plan is made");

    assert!(plan.needs_confirm());
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].argv, ["b4", "prep", "--auto-to-cc"]);
    assert_eq!(plan.steps[0].cwd, held.path());
    let said = action::execute(&plan.steps[0], git.environment()).expect("b4 runs");
    assert_eq!(said.status, Some(0), "{}", said.stderr());
    let said = said.stderr();
    assert!(
        said.contains("+ To: Series List <series@example.org>")
            && said.contains("+ Cc: dev@example.org"),
        "{said}"
    );

    // Whom the letter named stays, and b4 has nothing more to ask for.
    let mut series = the_series(&held);
    assert_eq!(
        addressed(&series, Tag::To),
        [
            "Alice Maintainer <alice@example.org>",
            "Series List <series@example.org>"
        ]
    );
    assert_eq!(
        addressed(&series, Tag::Cc),
        ["List A <list-a@lists.example.org>", "dev@example.org"]
    );
    local::ask(&git, &mut series).expect("b4 says");
    let said = series.said.expect("b4 said something");
    assert!(!said.needs_auto_to_cc && !said.needs_recipients);
}

#[test]
fn a_marked_letter_is_written_back_as_marked_and_with_everything_else_as_it_was() {
    if !has_b4() {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let held = held();
    let git = held.opened();
    let series = the_series(&held);

    // One of the two stays.
    let draft = cover::draft(&git, &series, &[true, false]).expect("the draft is written");
    let plan = draft.write(&series).expect("the plan is made");
    let step = &plan.steps[0];
    assert!(plan.needs_confirm());
    assert_eq!(step.argv, ["b4", "prep", "--edit-cover"]);
    assert_eq!(step.cwd, held.path());
    assert_eq!(step.env.get("GIT_CONFIG_COUNT"), Some(&String::from("1")));
    assert_eq!(
        step.env.get("GIT_CONFIG_KEY_0"),
        Some(&String::from("core.editor"))
    );
    let editor = step.env.get("GIT_CONFIG_VALUE_0").expect("an editor");
    assert!(editor.starts_with("cp "), "{editor}");
    let before = said_of_cover(&held, &series);
    assert!(
        !draft.taken(&git, &series).expect("the branch is read"),
        "the letter is not the draft yet"
    );
    let said = action::execute(step, git.environment()).expect("b4 runs");
    assert_eq!(said.status, Some(0), "{}", said.stderr());
    assert!(said.stderr().contains("Cover letter updated."), "{said:?}");

    let series = the_series(&held);
    assert!(
        draft.taken(&git, &series).expect("the branch is read"),
        "the letter on the branch is the draft now"
    );
    assert_eq!(
        cover::recipients(&series),
        vec![Recipient {
            tag: Tag::To,
            address: String::from("Alice Maintainer <alice@example.org>"),
        }]
    );
    let now = said_of_cover(&held, &series);
    assert!(now.contains("# A note to the person writing it."), "{now}");
    assert!(
        now.contains("Reviewed-by: Rev <rev@example.org>")
            && now.contains("Signed-off-by: Probe <probe@example.org>"),
        "{now}"
    );
    assert!(!now.contains("List A"), "the one not kept is gone: {now}");
    assert_eq!(
        now.split("--- b4-submit-tracking ---").nth(1),
        before.split("--- b4-submit-tracking ---").nth(1),
        "the tracking under the letter is as it was"
    );
    assert_eq!(series.patches.len(), 2);
    assert_eq!(series.cover.tracking.series.revision, 2);
    assert!(!series.dirty);
    drop(draft);

    // The last of them gone leaves a letter that names no one.
    let draft = cover::draft(&git, &series, &[false]).expect("the draft is written");
    let plan = draft.write(&series).expect("the plan is made");
    assert_eq!(
        action::carry_out(&plan, git.environment()).expect("b4 runs"),
        None
    );
    let series = the_series(&held);
    assert!(cover::recipients(&series).is_empty());
    assert!(
        said_of_cover(&held, &series).contains("# A note to the person writing it."),
        "the note stays"
    );

    // With nothing to change, b4 leaves the letter as it is.
    let draft = cover::draft(&git, &series, &[]).expect("the draft is written");
    let plan = draft.write(&series).expect("the plan is made");
    let said = action::execute(&plan.steps[0], git.environment()).expect("b4 runs");
    assert_eq!(said.status, Some(0), "{}", said.stderr());
    assert!(
        said.stderr().contains("Cover letter unchanged."),
        "{said:?}"
    );
}

#[test]
fn the_letter_is_opened_in_the_editor_loreroll_names() {
    let held = held();
    let series = the_series(&held);
    let editor = ["my editor", "--wait"].map(String::from);

    let step = cover::edit(&series, &editor).expect("the step is made");

    assert_eq!(step.argv, ["b4", "prep", "--edit-cover"]);
    assert_eq!(step.cwd, held.path());
    assert_eq!(
        step.env.get("GIT_CONFIG_VALUE_0"),
        Some(&String::from("'my editor' --wait"))
    );
}

#[test]
fn without_a_work_tree_the_letter_is_left_alone_and_a_marking_answers_for_each_recipient() {
    let held = held();
    let git = held.opened();
    let series = the_series(&held);

    assert_eq!(
        cover::draft(&git, &series, &[true])
            .expect_err("one answer for two recipients")
            .to_string(),
        "b4/probe: names 2 recipients, and 1 were answered for"
    );

    held.git(&["checkout", "-q", "main"]);
    let elsewhere = the_series(&held);
    assert!(
        matches!(cover::collect(&elsewhere), Err(Refusal::UncheckedOut)),
        "{:?}",
        cover::collect(&elsewhere)
    );
    assert!(
        matches!(
            cover::edit(&elsewhere, &[String::from("editor")]),
            Err(Refusal::UncheckedOut)
        ),
        "{:?}",
        cover::edit(&elsewhere, &[String::from("editor")])
    );
    let draft = cover::draft(&git, &elsewhere, &[true, true]).expect("the draft is written");
    assert!(
        matches!(draft.write(&elsewhere), Err(Refusal::UncheckedOut)),
        "{:?}",
        draft.write(&elsewhere)
    );
}
