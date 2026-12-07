//! Running what a plan says, as it says it. A step that sends mail is the exception: it runs
//! only where the person can answer, through [`send`].

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::process::Stdio;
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
/// one that said why. A step that sends mail is refused: only [`send`] runs one.
pub fn execute(step: &ActionStep, env: &BTreeMap<OsString, OsString>) -> Result<Said, Error> {
    let (program, args) = named(step)?;
    if step.risk == Risk::Send {
        return Err(refusal(
            step,
            "sends mail: only action::send runs a step that does, where the person answers",
        ));
    }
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
/// `Err` only when a step could not be run or waited for, or sends mail.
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

/// Runs the steps of the plan one after another, each as [`execute`] runs a step, and comes
/// back with what each of them said, the first first. `Err` when one could not be run or
/// waited for, or ended with anything but 0: nothing runs after it, its last words are the
/// error's, and what it left is for the person to finish or to undo. A step that sends mail
/// is refused, as [`execute`] refuses it.
pub fn carry_through(
    plan: &ActionPlan,
    env: &BTreeMap<OsString, OsString>,
) -> Result<Vec<Said>, Error> {
    let mut said = Vec::with_capacity(plan.steps.len());
    for step in &plan.steps {
        let answer = execute(step, env)?;
        if answer.status != Some(0) {
            return Err(Error::Command {
                command: step.shown(),
                dir: step.cwd.display().to_string(),
                status: answer.status,
                message: format!(
                    "{}: {}",
                    git::ended(answer.status),
                    git::tail(&format!("{}{}", answer.stderr(), answer.stdout()))
                ),
            });
        }
        said.push(answer);
    }
    Ok(said)
}

/// Runs the step where the person sees it, with the terminal of whoever calls: for a program
/// that talks to them, an editor. The caller gives the terminal up before and takes it back
/// after. The program reads what the person answers on `stdin`: the terminal, as the caller
/// has it — not the caller's own standard input, which a shell may have sent elsewhere. It is
/// waited for as long as it runs, and what the step says of its input is not written: the
/// terminal is its input. `Err` when it could not be run or waited for, and for a step that
/// sends mail: only [`send`] runs one. What comes back is its exit code, and `None` when a
/// signal ended it.
pub fn in_person(
    step: &ActionStep,
    env: &BTreeMap<OsString, OsString>,
    stdin: Stdio,
) -> Result<Option<i32>, Error> {
    if step.risk == Risk::Send {
        return Err(refusal(
            step,
            "sends mail: only action::send runs a step that does, where the person answers",
        ));
    }
    at_the_terminal(step, env, stdin)
}

/// Runs the step that sends mail, where the person sees it, reading what they answer on
/// `stdin` as [`in_person`] runs a step: b4 asks there once more before anything leaves, and
/// the person answers b4. It is the only way such a step runs — [`execute`], [`carry_out`] and
/// [`in_person`] refuse it — so nothing sends mail where nobody can answer. `Err` when the
/// step sends no mail, or could not be run or waited for. What comes back is its exit code,
/// and `None` when a signal ended it.
pub fn send(
    step: &ActionStep,
    env: &BTreeMap<OsString, OsString>,
    stdin: Stdio,
) -> Result<Option<i32>, Error> {
    if step.risk != Risk::Send {
        return Err(refusal(
            step,
            "sends no mail: it is run with execute or in_person",
        ));
    }
    at_the_terminal(step, env, stdin)
}

fn at_the_terminal(
    step: &ActionStep,
    env: &BTreeMap<OsString, OsString>,
    stdin: Stdio,
) -> Result<Option<i32>, Error> {
    let (program, args) = named(step)?;
    git::in_person(program, &args, &step.cwd, &environment(env, step), stdin)
}

/// Why a step is not run the way it was handed over.
fn refusal(step: &ActionStep, message: &str) -> Error {
    Error::Command {
        command: step.shown(),
        dir: step.cwd.display().to_string(),
        status: None,
        message: String::from(message),
    }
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
/// the step adds over it. Git's configuration comes counted through the environment, and a
/// step that sets some of its own adds to what is there already — the `GIT_CONFIG_*` a person
/// exported, which the program starts with as the process has it, or the caller's where it
/// sets a count: the step's entries are numbered past those, and the counts are summed. Git
/// goes by the entry numbered last, so the step's setting is the one in force.
fn environment(
    given: &BTreeMap<OsString, OsString>,
    step: &ActionStep,
) -> BTreeMap<OsString, OsString> {
    let counted = given
        .get(OsStr::new("GIT_CONFIG_COUNT"))
        .cloned()
        .or_else(|| env::var_os("GIT_CONFIG_COUNT"));
    surroundings(counted.as_deref(), given, step)
}

/// [`environment`] for a program that starts with git configuration in `counted` entries of
/// the environment, before any the step sets: `None` when it starts with none.
fn surroundings(
    counted: Option<&OsStr>,
    given: &BTreeMap<OsString, OsString>,
    step: &ActionStep,
) -> BTreeMap<OsString, OsString> {
    let added = entries(step.env.get("GIT_CONFIG_COUNT").map(OsStr::new));
    // With the step's entries past it, a count at the most an int holds is one git refuses
    // the same way: nothing there to keep.
    let theirs = match entries(counted) {
        theirs if theirs.saturating_add(added) <= MOST_ENTRIES => theirs,
        _ => 0,
    };
    given
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .chain(step.env.iter().map(|(name, value)| {
            let name = match name
                .strip_prefix("GIT_CONFIG_")
                .and_then(|rest| rest.split_once('_'))
            {
                Some((kind @ ("KEY" | "VALUE"), at)) if theirs > 0 => {
                    at.parse::<usize>().map_or_else(
                        |_| name.clone(),
                        |at| format!("GIT_CONFIG_{kind}_{}", at.saturating_add(theirs)),
                    )
                }
                _ => name.clone(),
            };
            (OsString::from(name), OsString::from(value))
        }))
        .chain((added > 0).then(|| {
            (
                OsString::from("GIT_CONFIG_COUNT"),
                OsString::from(theirs.saturating_add(added).to_string()),
            )
        }))
        .collect()
}

/// The most entries of git configuration a count may name: what an int holds.
const MOST_ENTRIES: usize = i32::MAX as usize;

/// How many entries of git configuration a `GIT_CONFIG_COUNT` of `count` names. What git
/// would refuse — not a number, or more than an int holds — names none: there is nothing
/// there to keep.
fn entries(count: Option<&OsStr>) -> usize {
    count
        .and_then(|count| count.to_str())
        .and_then(|count| count.parse::<usize>().ok())
        .filter(|count| *count <= MOST_ENTRIES)
        .unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn step(argv: &[&str], stdin: Option<&str>) -> ActionStep {
        step_of(Risk::ReadOnly, argv, stdin)
    }

    fn step_of(risk: Risk, argv: &[&str], stdin: Option<&str>) -> ActionStep {
        ActionStep {
            argv: argv.iter().map(|word| word.to_string()).collect(),
            stdin: stdin.map(str::to_string),
            cwd: std::env::temp_dir(),
            env: BTreeMap::new(),
            risk,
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
    fn git_configuration_a_step_sets_adds_to_what_the_caller_gives() {
        let given = [
            (OsString::from("GIT_CONFIG_COUNT"), OsString::from("2")),
            (
                OsString::from("GIT_CONFIG_KEY_0"),
                OsString::from("user.email"),
            ),
            (
                OsString::from("GIT_CONFIG_VALUE_0"),
                OsString::from("ada@example.org"),
            ),
            (
                OsString::from("GIT_CONFIG_KEY_1"),
                OsString::from("core.editor"),
            ),
            (
                OsString::from("GIT_CONFIG_VALUE_1"),
                OsString::from("their own"),
            ),
            (OsString::from("GIT_CONFIG_NOSYSTEM"), OsString::from("1")),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>();
        let asked = step(&["git", "config", "--get", "core.editor"], None)
            .with_git_config("core.editor", "the step's own");

        let surroundings = environment(&given, &asked);
        let said = |name: &str| surroundings.get(OsStr::new(name));
        assert_eq!(said("GIT_CONFIG_COUNT"), Some(&OsString::from("3")));
        assert_eq!(
            said("GIT_CONFIG_KEY_0"),
            Some(&OsString::from("user.email"))
        );
        assert_eq!(
            said("GIT_CONFIG_KEY_1"),
            Some(&OsString::from("core.editor"))
        );
        assert_eq!(
            said("GIT_CONFIG_KEY_2"),
            Some(&OsString::from("core.editor"))
        );
        assert_eq!(
            said("GIT_CONFIG_VALUE_2"),
            Some(&OsString::from("the step's own"))
        );
        assert_eq!(said("GIT_CONFIG_NOSYSTEM"), Some(&OsString::from("1")));

        // Git goes by the entry numbered last: the step's setting is the one in force.
        let said = execute(&asked, &given).expect("git runs");
        assert_eq!(said.stdout(), "the step's own\n");
    }

    #[test]
    fn a_persons_exported_git_configuration_stays_whole_under_a_steps_own() {
        let exported = [
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "user.email"),
            ("GIT_CONFIG_VALUE_0", "ada@example.org"),
            ("GIT_CONFIG_KEY_1", "user.name"),
            ("GIT_CONFIG_VALUE_1", "Ada Lovelace"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ];
        let asked = step(&["git", "config", "--get", "core.editor"], None)
            .with_git_config("core.editor", "the step's own");

        let added = surroundings(Some(OsStr::new("2")), &BTreeMap::new(), &asked);
        assert_eq!(
            added.get(OsStr::new("GIT_CONFIG_COUNT")),
            Some(&OsString::from("3"))
        );
        assert_eq!(
            added.get(OsStr::new("GIT_CONFIG_KEY_0")),
            None,
            "no entry of the person's is written over"
        );
        assert_eq!(
            added.get(OsStr::new("GIT_CONFIG_KEY_2")),
            Some(&OsString::from("core.editor"))
        );

        // As the program runs: from what the person exported, with the step's additions over
        // it. Git goes by the entry numbered last, and the person's others stand.
        let git_says = |setting: &str| {
            let output = std::process::Command::new("git")
                .args(["config", "--get", setting])
                .env_clear()
                .envs(exported)
                .envs(&added)
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git says nothing of {setting}");
            String::from_utf8(output.stdout).expect("text")
        };
        assert_eq!(git_says("core.editor"), "the step's own\n");
        assert_eq!(git_says("user.email"), "ada@example.org\n");
        assert_eq!(git_says("user.name"), "Ada Lovelace\n");

        // A count git would refuse leaves nothing to keep — no number, or one that with the
        // step's entry runs past what a count may hold: the step's entries stand as they are.
        for count in ["many", "2147483647"] {
            let added = surroundings(Some(OsStr::new(count)), &BTreeMap::new(), &asked);
            assert_eq!(
                added.get(OsStr::new("GIT_CONFIG_COUNT")),
                Some(&OsString::from("1")),
                "{count}"
            );
            assert_eq!(
                added.get(OsStr::new("GIT_CONFIG_KEY_0")),
                Some(&OsString::from("core.editor")),
                "{count}"
            );
        }
    }

    #[test]
    fn a_step_before_the_person_reads_what_is_answered_from_the_stdin_it_is_given() {
        let room = tempfile::tempdir().expect("a place");
        let answers = room.path().join("answers");
        std::fs::write(&answers, "yes\n").expect("the answer is written");
        let heard = room.path().join("heard");
        let asked = step(
            &[
                "sh",
                "-c",
                &format!("read answer; echo \"$answer\" > '{}'", heard.display()),
            ],
            None,
        );
        let stdin = Stdio::from(std::fs::File::open(&answers).expect("the answers are read"));

        in_person(&asked, &BTreeMap::new(), stdin).expect("it runs");

        assert_eq!(
            std::fs::read_to_string(&heard).expect("what was heard"),
            "yes\n"
        );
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
        let ended = in_person(
            &step(&["sh", "-c", "exit 7"], None),
            &BTreeMap::new(),
            Stdio::inherit(),
        )
        .expect("it runs");
        assert_eq!(ended, Some(7));

        let gone = in_person(
            &step(&["loreroll-no-such-program"], None),
            &BTreeMap::new(),
            Stdio::inherit(),
        )
        .expect_err("it is not installed");
        assert!(gone.to_string().contains("could not be run"), "{gone}");

        let empty = in_person(&step(&[], None), &BTreeMap::new(), Stdio::inherit())
            .expect_err("nothing is named");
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

    #[test]
    fn a_step_that_sends_mail_runs_only_before_the_person() {
        let mailing = step_of(Risk::Send, &["sh", "-c", "exit 7"], None);

        let refused = execute(&mailing, &BTreeMap::new()).expect_err("it is refused");
        assert!(refused.to_string().contains("sends mail"), "{refused}");
        let refused =
            in_person(&mailing, &BTreeMap::new(), Stdio::inherit()).expect_err("it is refused");
        assert!(refused.to_string().contains("sends mail"), "{refused}");
        let plan = ActionPlan {
            title: String::from("would send"),
            steps: vec![mailing.clone()],
        };
        let refused = carry_out(&plan, &BTreeMap::new()).expect_err("it is refused");
        assert!(refused.to_string().contains("sends mail"), "{refused}");

        // Where the person answers, it runs like any step at the terminal.
        assert_eq!(
            send(&mailing, &BTreeMap::new(), Stdio::inherit()).expect("it runs"),
            Some(7)
        );
        let refused = send(&step(&["true"], None), &BTreeMap::new(), Stdio::inherit())
            .expect_err("it sends no mail");
        assert!(refused.to_string().contains("sends no mail"), "{refused}");
    }

    #[test]
    fn a_plan_comes_back_with_what_every_step_said_and_with_the_words_of_one_that_did_not_end_well()
    {
        let plan = ActionPlan {
            title: String::from("says"),
            steps: vec![
                step(&["sh", "-c", "echo one"], None),
                step(&["sh", "-c", "echo two >&2"], None),
            ],
        };

        let said = carry_through(&plan, &BTreeMap::new()).expect("they end well");

        assert_eq!(said[0].stdout(), "one\n");
        assert_eq!(said[1].stderr(), "two\n");

        let plan = ActionPlan {
            steps: vec![
                step(&["true"], None),
                step(&["sh", "-c", "echo why >&2; exit 5"], None),
            ],
            ..plan
        };
        let refused = carry_through(&plan, &BTreeMap::new()).expect_err("one did not end well");
        assert!(
            matches!(
                &refused,
                Error::Command {
                    status: Some(5),
                    ..
                }
            ),
            "{refused}"
        );
        assert!(
            refused.to_string().ends_with("exited with status 5: why"),
            "{refused}"
        );
    }
}
