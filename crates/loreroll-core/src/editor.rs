//! The editor a file is opened in when the person is to change it by hand.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use crate::git::{Git, run};
use crate::model::{self, ActionStep, Risk};

/// How long `git config` may take.
const PATIENCE: Duration = Duration::from_secs(10);

/// The editor, as b4 chooses it: the `core.editor` of the repository, else `EDITOR`, else
/// `vi`. It is the program and its arguments, as b4 splits what was chosen: by whitespace,
/// with quotes taken as one.
pub fn of(git: &Git, editor: Option<&OsStr>) -> Vec<String> {
    let chosen = configured(git)
        .or_else(|| editor.map(|value| value.to_string_lossy().into_owned()))
        .map(|chosen| words(chosen.trim()))
        .unwrap_or_default();
    if chosen.is_empty() {
        vec![String::from("vi")]
    } else {
        chosen
    }
}

/// What the repository says the editor is, when it says.
fn configured(git: &Git) -> Option<String> {
    match run(
        "git",
        &["config", "--get", "core.editor"],
        git.root(),
        git.environment(),
        PATIENCE,
    ) {
        Ok(said) => Some(String::from_utf8_lossy(&said).trim_end().to_string()),
        // No answer is an unset variable, with status 1. Anything else is taken the same way:
        // the environment and then `vi` have a word to say still.
        Err(_) => None,
    }
}

/// The step that opens `file` at `line` in the editor, in the directory `dir`: the editor,
/// `+line`, and the file.
pub fn open_at(editor: &[String], file: &Path, line: u32, dir: &Path) -> ActionStep {
    let mut argv = editor.to_vec();
    argv.push(format!("+{line}"));
    argv.push(file.display().to_string());
    ActionStep {
        argv,
        stdin: None,
        cwd: dir.to_path_buf(),
        env: BTreeMap::new(),
        risk: Risk::LocalMutate,
        summary: format!("the editor, at line {line} of {}", file.display()),
    }
}

/// The editor as a program is told it in one string: its words as a shell takes them, so that
/// b4, which splits what git says the editor is, runs the same program with the same
/// arguments.
pub fn as_setting(editor: &[String]) -> String {
    editor
        .iter()
        .map(|word| model::shell_word(word))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The step with `editor` put where b4 asks git what the editor is. b4 asks git first and the
/// environment after, so an `EDITOR` in the environment alone is ignored where the repository
/// or the person names an editor in git's configuration. Told through git's environment, the
/// editor is what this one run is given, and nothing is written to any configuration.
pub fn taking_over(step: ActionStep, editor: &[String]) -> ActionStep {
    step.with_git_config("core.editor", &as_setting(editor))
}

/// Splits a command as a shell takes its words, which is how b4 runs an editor: whitespace
/// separates, `'…'` keeps all inside, `"…"` lets a backslash escape a quote and itself, and
/// outside them a backslash escapes what follows.
pub fn words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => match c {
                '\'' => quote = None,
                _ => word.push(c),
            },
            Some(_) => match c {
                '"' => quote = None,
                '\\' if matches!(chars.peek(), Some('"') | Some('\\')) => {
                    if let Some(escaped) = chars.next() {
                        word.push(escaped);
                    }
                }
                _ => word.push(c),
            },
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    if let Some(&escaped) = chars.peek() {
                        chars.next();
                        word.push(escaped);
                    }
                }
                c if c.is_whitespace() => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                }
                _ => word.push(c),
            },
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// A repository, with `config` set in it when given.
    fn repo(config: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().expect("a repository");
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git {}", args.join(" "));
        };
        git(&["init", "-q"]);
        for (name, value) in config {
            git(&["config", name, value]);
        }
        dir
    }

    #[test]
    fn the_editor_is_what_the_repository_says_then_the_environment_then_vi() {
        let plain = repo(&[]);
        let git = Git::at(plain.path()).expect("the repository");

        assert_eq!(of(&git, None), ["vi"]);
        assert_eq!(of(&git, Some(OsStr::new("nano"))), ["nano"]);
        assert_eq!(
            of(&git, Some(OsStr::new("code --wait"))),
            ["code", "--wait"]
        );
        // An editor named as nothing is no editor.
        assert_eq!(of(&git, Some(OsStr::new("  "))), ["vi"]);

        let chosen = repo(&[("core.editor", "emacsclient -t")]);
        let git = Git::at(chosen.path()).expect("the repository");
        // The repository wins over the environment, as with b4.
        assert_eq!(of(&git, Some(OsStr::new("vim"))), ["emacsclient", "-t"]);
    }

    #[test]
    fn a_step_opens_the_file_at_the_line_in_the_editor() {
        let step = open_at(
            &["vim".to_string()],
            Path::new("/home/ada/linux/drivers/frob.c"),
            41,
            Path::new("/home/ada/linux"),
        );

        assert_eq!(step.argv, ["vim", "+41", "/home/ada/linux/drivers/frob.c"]);
        assert_eq!(step.cwd, Path::new("/home/ada/linux"));
        assert_eq!(step.risk, Risk::LocalMutate);
        assert_eq!(step.shown(), "vim +41 /home/ada/linux/drivers/frob.c");
    }

    #[test]
    fn a_command_is_split_as_a_shell_takes_its_words() {
        assert_eq!(words("vim"), ["vim"]);
        assert_eq!(words("  code   --wait  "), ["code", "--wait"]);
        assert_eq!(
            words("'/usr/bin/my editor' --wait"),
            ["/usr/bin/my editor", "--wait"]
        );
        assert_eq!(words("\"/usr/bin/my editor\""), ["/usr/bin/my editor"]);
        assert_eq!(words(r"/usr/bin/my\ editor"), ["/usr/bin/my editor"]);
        assert_eq!(
            words(r#"editor "a\"b" 'c\x' "d\\e""#),
            [r#"editor"#, "a\"b", r"c\x", r"d\e"]
        );
        assert_eq!(words("editor\nnext"), ["editor", "next"]);
        // A quote left open keeps what came in it.
        assert_eq!(words("editor 'unclosed file"), ["editor", "unclosed file"]);
    }

    #[test]
    fn the_editor_is_one_setting_that_splits_back_into_its_words() {
        let editor = ["my editor", "--wait", "a b.txt"]
            .map(String::from)
            .to_vec();
        assert_eq!(as_setting(&editor), "'my editor' --wait 'a b.txt'");
        assert_eq!(words(&as_setting(&editor)), editor);

        let asked = taking_over(
            open_at(&editor, Path::new("/repo/f.c"), 12, Path::new("/repo")),
            &editor,
        );
        assert_eq!(
            asked.env.get("GIT_CONFIG_KEY_0"),
            Some(&String::from("core.editor"))
        );
        assert_eq!(
            asked.env.get("GIT_CONFIG_VALUE_0"),
            Some(&String::from("'my editor' --wait 'a b.txt'"))
        );
    }
}
