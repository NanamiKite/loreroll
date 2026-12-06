//! What loreroll asks to have run for the person: shown as the commands it is, and run as
//! shown.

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
    /// The command as a shell would spell it, its input included.
    pub fn shown(&self) -> String {
        let command = self
            .argv
            .iter()
            .map(|word| shell_word(word))
            .collect::<Vec<_>>()
            .join(" ");
        match &self.stdin {
            Some(input) => format!("echo {} | {}", shell_word(input.trim_end()), command),
            None => command,
        }
    }
}

/// The word as a shell takes it as one: quoted when it has a character that means something
/// to one.
fn shell_word(word: &str) -> String {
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
    fn a_step_survives_the_json_round_trip_with_its_absent_input_as_null() {
        let said = serde_json::to_string(&step(Risk::Send)).expect("it is written");
        assert!(said.contains("\"stdin\":null"), "{said}");
        assert!(said.contains("\"risk\":\"send\""), "{said}");
        let back: ActionStep = serde_json::from_str(&said).expect("it is read back");
        assert_eq!(back, step(Risk::Send));
    }
}
