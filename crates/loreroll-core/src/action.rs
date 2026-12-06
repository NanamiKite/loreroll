//! Running what a plan says, as it says it.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use crate::Error;
use crate::git::{Said, said};
use crate::model::{ActionStep, Risk};

/// How long a step that only reads may take. b4 is Python, and it formats every patch of the
/// series before it answers.
const READING: Duration = Duration::from_secs(120);
/// How long a step that changes something may take. b4 has git-filter-repo rewrite the
/// history of the whole repository for the trailers, which on a large one takes minutes, and
/// must not be ended halfway.
const CHANGING: Duration = Duration::from_secs(30 * 60);

/// Runs the step as it is written — the program and the arguments it names, in its directory,
/// with nothing to read but what it says — and comes back with all it said and how it ended.
/// `Err` when it could not be run or waited for: one that failed is one that said why.
pub fn execute(step: &ActionStep, env: &BTreeMap<OsString, OsString>) -> Result<Said, Error> {
    let Some((program, args)) = step.argv.split_first() else {
        return Err(Error::Command {
            command: String::from("(no program)"),
            dir: step.cwd.display().to_string(),
            status: None,
            message: String::from("the step names no program"),
        });
    };
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    said(
        program,
        &args,
        step.stdin.as_deref().map(str::as_bytes),
        &step.cwd,
        env,
        match step.risk {
            Risk::ReadOnly => READING,
            _ => CHANGING,
        },
    )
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
            risk: crate::model::Risk::ReadOnly,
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
    fn a_program_that_cannot_be_run_and_one_that_names_nothing_are_errors() {
        let gone = execute(&step(&["loreroll-no-such-program"], None), &BTreeMap::new())
            .expect_err("it is not installed");
        assert!(gone.to_string().contains("could not be run"), "{gone}");

        let empty = execute(&step(&[], None), &BTreeMap::new()).expect_err("nothing is named");
        assert!(empty.to_string().contains("names no program"), "{empty}");
    }
}
