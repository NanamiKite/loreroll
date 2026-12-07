//! What loreroll asks to have run for the person: shown as the commands it is, and run as
//! shown.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Something loreroll would run, as the commands it is made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionPlan {
    /// What it is for, in a sentence.
    pub title: String,
    pub steps: Vec<ActionStep>,
}

/// One command of a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionStep {
    /// The program and its arguments, as they are run: no shell in between.
    pub argv: Vec<String>,
    /// What is written to the program's standard input, when something is.
    pub stdin: Option<String>,
    /// The directory it is run in.
    pub cwd: PathBuf,
    /// What it is given in its environment beyond what every program loreroll runs gets.
    pub env: BTreeMap<String, String>,
    /// What it may change.
    pub risk: Risk,
    /// What it does, in a sentence.
    pub summary: String,
}

/// What a step may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Nothing outside what loreroll keeps for itself.
    ReadOnly,
    /// The repository it is run in.
    LocalMutate,
    /// Mail goes out. It is never run without the person saying so.
    Send,
}

impl ActionPlan {
    /// Whether the person has to say so before it is run.
    pub fn needs_confirm(&self) -> bool {
        self.steps.iter().any(|step| step.risk != Risk::ReadOnly)
    }
}

impl ActionStep {
    /// The same step with `name` set to `value` in its environment.
    pub fn in_env(mut self, name: &str, value: &str) -> Self {
        self.env.insert(name.to_string(), value.to_string());
        self
    }

    /// The same step with git's configuration `name` set to `value`, as git is told through
    /// its environment: nothing is written to any configuration, and a program that asks git
    /// what is configured, as b4 does, sees it before what the repository or the person says.
    pub fn with_git_config(mut self, name: &str, value: &str) -> Self {
        // A count already there that git would refuse — no number, or one that leaves no room
        // for the entry to come — is no entry to come after: the first takes its place.
        let next = self
            .env
            .get("GIT_CONFIG_COUNT")
            .and_then(|count| count.parse::<usize>().ok())
            .filter(|count| *count < i32::MAX as usize)
            .unwrap_or(0);
        self.env
            .insert(String::from("GIT_CONFIG_COUNT"), (next + 1).to_string());
        self.env
            .insert(format!("GIT_CONFIG_KEY_{next}"), name.to_string());
        self.env
            .insert(format!("GIT_CONFIG_VALUE_{next}"), value.to_string());
        self
    }

    /// The command as a shell would spell it: its environment first, its input last.
    pub fn shown(&self) -> String {
        let mut spelled = String::new();
        for (name, value) in &self.env {
            spelled.push_str(&format!("{}={} ", shell_word(name), shell_word(value)));
        }
        spelled.push_str(
            &self
                .argv
                .iter()
                .map(|word| shell_word(word))
                .collect::<Vec<_>>()
                .join(" "),
        );
        if let Some(input) = &self.stdin {
            return format!("echo {} | {spelled}", shell_word(input.trim_end()));
        }
        spelled
    }
}

/// The word as a shell takes it as one: quoted when it has a character that means something
/// to one.
pub(crate) fn shell_word(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| !c.is_whitespace() && !"|&;<>()$`\\\"'*?[#~=%".contains(c));
    if plain {
        word.to_string()
    } else {
        // Nothing inside single quotes means anything to a shell but a single quote, which
        // ends them: around one they are closed, the quote is escaped, and they open again.
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    fn step(risk: Risk) -> ActionStep {
        ActionStep {
            argv: vec![String::from("true")],
            stdin: None,
            cwd: PathBuf::from("/repo"),
            env: BTreeMap::new(),
            risk,
            summary: String::from("does nothing"),
        }
    }

    #[test]
    fn a_step_is_shown_as_a_shell_would_spell_it() {
        let asked = ActionStep {
            argv: [
                "b4",
                "--offline-mode",
                "trailers",
                "-u",
                "--use-local-mbox",
                "/tmp/a b/it's.mbox",
                "p1@example.org",
            ]
            .map(String::from)
            .to_vec(),
            stdin: Some(String::from("n\n")),
            ..step(Risk::ReadOnly)
        };
        assert_eq!(
            asked.shown(),
            "echo n | b4 --offline-mode trailers -u --use-local-mbox '/tmp/a b/it'\\''s.mbox' p1@example.org"
        );
        assert_eq!(step(Risk::ReadOnly).shown(), "true");
    }

    #[test]
    fn a_plan_needs_the_person_to_say_so_when_a_step_changes_anything() {
        let plan = |steps| ActionPlan {
            title: String::from("nothing"),
            steps,
        };
        assert!(!plan(vec![step(Risk::ReadOnly)]).needs_confirm());
        assert!(plan(vec![step(Risk::LocalMutate)]).needs_confirm());
        assert!(plan(vec![step(Risk::Send)]).needs_confirm());
    }

    #[test]
    fn a_step_shows_its_environment_before_its_command() {
        let asked = step(Risk::LocalMutate)
            .in_env("EDITOR", "my editor")
            .in_env("B4_QUIET", "1");

        assert_eq!(asked.shown(), "B4_QUIET=1 EDITOR='my editor' true");
        assert_eq!(
            step(Risk::LocalMutate)
                .with_git_config("core.editor", "code --wait")
                .shown(),
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.editor GIT_CONFIG_VALUE_0='code --wait' true"
        );
        let answered = ActionStep {
            stdin: Some(String::from("y\n")),
            ..step(Risk::LocalMutate)
        };
        assert_eq!(
            answered.with_git_config("core.editor", "vim").shown(),
            "echo y | GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.editor GIT_CONFIG_VALUE_0=vim true"
        );
    }

    #[test]
    fn what_git_is_told_through_its_environment_comes_after_what_it_is_told_already() {
        let asked = step(Risk::LocalMutate)
            .with_git_config("core.editor", "vim")
            .with_git_config("user.name", "Ada");

        assert_eq!(
            asked.env.into_iter().collect::<Vec<_>>(),
            [
                (String::from("GIT_CONFIG_COUNT"), String::from("2")),
                (
                    String::from("GIT_CONFIG_KEY_0"),
                    String::from("core.editor")
                ),
                (String::from("GIT_CONFIG_KEY_1"), String::from("user.name")),
                (String::from("GIT_CONFIG_VALUE_0"), String::from("vim")),
                (String::from("GIT_CONFIG_VALUE_1"), String::from("Ada")),
            ]
        );
    }

    #[test]
    fn a_count_a_step_carries_that_git_would_refuse_is_no_entry_to_come_after() {
        for count in ["many", "2147483647", "18446744073709551615"] {
            let asked = step(Risk::LocalMutate)
                .in_env("GIT_CONFIG_COUNT", count)
                .with_git_config("core.editor", "vim");

            assert_eq!(
                asked.env.get("GIT_CONFIG_COUNT"),
                Some(&String::from("1")),
                "{count}"
            );
            assert_eq!(
                asked.env.get("GIT_CONFIG_KEY_0"),
                Some(&String::from("core.editor")),
                "{count}"
            );
        }
    }

    #[test]
    fn a_step_survives_the_json_round_trip_with_its_absent_input_as_null() {
        let said = serde_json::to_string(&step(Risk::Send)).expect("it is written");
        assert!(said.contains("\"stdin\":null"), "{said}");
        assert!(said.contains("\"risk\":\"send\""), "{said}");
        let back: ActionStep = serde_json::from_str(&said).expect("it is read back");
        assert_eq!(back, step(Risk::Send));
    }

    #[test]
    fn a_step_with_its_environment_survives_the_json_round_trip_as_an_object() {
        let said = serde_json::to_string(&step(Risk::Send)).expect("it is written");
        assert!(said.contains("\"env\":{}"), "{said}");

        let asked = step(Risk::LocalMutate).with_git_config("core.editor", "code --wait");
        let said = serde_json::to_string(&asked).expect("it is written");
        assert!(
            said.contains(
                "\"env\":{\"GIT_CONFIG_COUNT\":\"1\",\"GIT_CONFIG_KEY_0\":\"core.editor\",\"GIT_CONFIG_VALUE_0\":\"code --wait\"}"
            ),
            "{said}"
        );
        let back: ActionStep = serde_json::from_str(&said).expect("it is read back");
        assert_eq!(back, asked);
    }
}
