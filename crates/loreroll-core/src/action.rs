//! Running what a plan says, as it says it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use crate::Error;
use crate::git::{self, Said, said};
use crate::model::{ActionPlan, ActionStep, Risk};

/// How long a step that only reads may take. b4 is Python, and it formats every patch of the
/// series before it answers.
const READING: Duration = Duration::from_secs(120);
/// How long a step that changes something may take. b4 has git-filter-repo rewrite the
/// history of the whole repository for the trailers, which on a large one takes minutes, and
/// must not be ended halfway.
const CHANGING: Duration = Duration::from_secs(30 * 60);

/// Runs the step as it is written — the program and the arguments it names, in its directory,
/// with its environment and nothing to read but what it says — and comes back with all it
/// said and how it ended. `Err` when it could not be run or waited for: one that failed is
/// one that said why.
pub fn execute(step: &ActionStep, env: &BTreeMap<OsString, OsString>) -> Result<Said, Error> {
    let (program, args) = named(step)?;
    said(
        program,
        &args,
        step.stdin.as_deref().map(str::as_bytes),
        &step.cwd,
        &environment(env, step),
        match step.risk {
            Risk::ReadOnly => READING,
            _ => CHANGING,
        },
    )
}

/// Runs the steps of the plan one after another, each as [`execute`] runs a step, and comes
/// back with what the first to end with anything but 0 said: nothing runs after it, and what
/// it left is for the person to finish or to undo. `Ok(None)` when every step ended with 0.
/// `Err` only when a step could not be run or waited for.
pub fn carry_out(
    plan: &ActionPlan,
    env: &BTreeMap<OsString, OsString>,
) -> Result<Option<Said>, Error> {
    for step in &plan.steps {
        let said = execute(step, env)?;
        if said.status != Some(0) {
            return Ok(Some(said));
        }
    }
    Ok(None)
}

/// Runs the step where the person sees it, with the terminal of whoever calls: for a program
/// that talks to them, an editor. The caller gives the terminal up before and takes it back
/// after. It is waited for as long as it runs, and what the step says of its input is not
/// written: the terminal is its input. `Err` when it could not be run or waited for. What
/// comes back is its exit code, and `None` when a signal ended it.
pub fn in_person(
    step: &ActionStep,
    env: &BTreeMap<OsString, OsString>,
) -> Result<Option<i32>, Error> {
    let (program, args) = named(step)?;
    git::in_person(program, &args, &step.cwd, &environment(env, step))
}

/// The program the step names and its arguments. `Err` when it names no program.
fn named(step: &ActionStep) -> Result<(&str, Vec<&str>), Error> {
    let Some((program, args)) = step.argv.split_first() else {
        return Err(Error::Command {
            command: String::from("(no program)"),
            dir: step.cwd.display().to_string(),
            status: None,
            message: String::from("the step names no program"),
        });
    };
    Ok((program, args.iter().map(String::as_str).collect()))
}

/// What the step runs with in its environment: what the caller gives every program, and what
/// the step adds over it.
fn environment(
    given: &BTreeMap<OsString, OsString>,
    step: &ActionStep,
) -> BTreeMap<OsString, OsString> {
    given
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .chain(
            step.env
                .iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value))),
        )
        .collect()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn step(argv: &[&str], stdin: Option<&str>) -> ActionStep {
        ActionStep {
            argv: argv.iter().map(|word| word.to_string()).collect(),
            stdin: stdin.map(str::to_string),
            cwd: std::env::temp_dir(),
            env: BTreeMap::new(),
            risk: Risk::ReadOnly,
            summary: String::from("says something"),
        }
    }

    #[test]
    fn a_step_runs_as_written_and_comes_back_with_all_it_said() {
        let said = execute(
            &step(
                &[
                    "sh",
                    "-c",
                    "read answer; echo out:$answer; echo err:$answer >&2; exit 3",
                ],
                Some("n\n"),
            ),
            &BTreeMap::new(),
        )
        .expect("it runs");

        assert_eq!(said.status, Some(3));
        assert_eq!(said.stdout(), "out:n\n");
        assert_eq!(said.stderr(), "err:n\n");
    }

    #[test]
    fn a_step_runs_with_what_it_adds_to_the_environment_it_is_given() {
        let given = [
            (OsString::from("FROM_CALLER"), OsString::from("caller")),
            (OsString::from("SAME"), OsString::from("caller")),
        ]
        .into_iter()
        .collect();
        let asked = step(
            &["sh", "-c", "echo \"$FROM_STEP/$FROM_CALLER/$SAME\""],
            None,
        )
        .in_env("FROM_STEP", "step")
        .in_env("SAME", "step");

        let said = execute(&asked, &given).expect("it runs");

        assert_eq!(said.stdout(), "step/caller/step\n");
    }

    #[test]
    fn a_program_that_cannot_be_run_and_one_that_names_nothing_are_errors() {
        let gone = execute(&step(&["loreroll-no-such-program"], None), &BTreeMap::new())
            .expect_err("it is not installed");
        assert!(gone.to_string().contains("could not be run"), "{gone}");

        let empty = execute(&step(&[], None), &BTreeMap::new()).expect_err("nothing is named");
        assert!(empty.to_string().contains("names no program"), "{empty}");
    }

    #[test]
    fn a_step_runs_where_the_person_sees_it_and_comes_back_with_how_it_ended() {
        let ended =
            in_person(&step(&["sh", "-c", "exit 7"], None), &BTreeMap::new()).expect("it runs");
        assert_eq!(ended, Some(7));

        let gone = in_person(&step(&["loreroll-no-such-program"], None), &BTreeMap::new())
            .expect_err("it is not installed");
        assert!(gone.to_string().contains("could not be run"), "{gone}");

        let empty = in_person(&step(&[], None), &BTreeMap::new()).expect_err("nothing is named");
        assert!(empty.to_string().contains("names no program"), "{empty}");
    }

    #[test]
    fn a_plan_runs_its_steps_in_turn_and_stops_at_the_first_that_did_not_end_well() {
        let room = tempfile::tempdir().expect("a place for what a step leaves");
        let marker = room.path().join("ran");
        let plan = ActionPlan {
            title: String::from("runs three steps"),
            steps: vec![
                step(&["true"], None),
                step(&["sh", "-c", "echo why >&2; exit 5"], None),
                step(&["touch", marker.to_str().expect("a path is text")], None),
            ],
        };

        let said = carry_out(&plan, &BTreeMap::new())
            .expect("the steps run")
            .expect("one of them did not end well");

        assert_eq!(said.status, Some(5));
        assert_eq!(said.stderr(), "why\n");
        // Nothing runs after the step that did not end well.
        assert!(!marker.exists());

        let whole = ActionPlan {
            steps: vec![step(&["true"], None), step(&["true"], None)],
            ..plan
        };
        assert!(
            carry_out(&whole, &BTreeMap::new())
                .expect("they run")
                .is_none()
        );
    }
}
