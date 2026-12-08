//! What `b4 prep --check` came to: what the checker said of each patch, told apart from how
//! b4 words it.

use serde::{Deserialize, Serialize};

/// What `b4 prep --check` said of the patches of a series.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    /// One per patch, in the order b4 checked them.
    pub patches: Vec<Checked>,
    /// What b4 counted at the end, when it got that far.
    pub counted: Option<Counted>,
    /// What b4 said, word for word, without the colours it paints its marks with. It is what
    /// is shown when nothing was read of it.
    pub said: String,
}

impl Checks {
    /// Reads what `b4 prep --check` wrote. b4 says everything on standard error, and ends
    /// with 0 whatever the checker found.
    pub fn read(said: &str) -> Self {
        let mut checks = Self::default();
        for line in said.lines() {
            let (painted, text) = mark(line);
            checks.said.push_str(&unpainted(line));
            checks.said.push('\n');
            let text = text.trim();
            if line.starts_with(' ') {
                // Under a patch: one thing the checker said of it.
                if let Some(patch) = checks.patches.last_mut() {
                    patch.findings.push(Finding::read(painted, text));
                }
            } else if let Some((commit, subject)) = patch_of(text) {
                checks.patches.push(Checked {
                    commit: commit.to_string(),
                    subject: subject.to_string(),
                    findings: Vec::new(),
                });
            } else if let Some(counted) = Counted::read(text) {
                checks.counted = Some(counted);
            }
        }
        checks
    }

    /// How the patches came out: as b4 counted them, else as they lie.
    pub fn counted(&self) -> Counted {
        self.counted.unwrap_or_else(|| {
            self.patches
                .iter()
                .fold(Counted::default(), |counted, patch| counted.and(patch))
        })
    }

    /// Why b4 could not check, in its words: the whole of what it said when it said
    /// nothing of a patch. `None` while patches were checked.
    pub fn complaint(&self) -> Option<String> {
        if self.patches.is_empty() && self.counted.is_none() {
            Some(self.said.trim_end().to_string())
        } else {
            None
        }
    }
}

/// What the checker said of one patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    /// The first twelve characters of the commit's hash, as b4 writes it.
    pub commit: String,
    pub subject: String,
    /// What the checker said of it, in the order it said it. Empty when the patch passed.
    pub findings: Vec<Finding>,
}

impl Checked {
    /// How the patch came out of the check.
    pub fn verdict(&self) -> Verdict {
        if self
            .findings
            .iter()
            .any(|finding| finding.level == Level::Error)
        {
            Verdict::Fail
        } else if self.findings.is_empty() {
            Verdict::Pass
        } else {
            Verdict::Warn
        }
    }
}

/// How a patch came out of the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Warn,
    Fail,
}

/// One thing the checker said of a patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// Whether the checker calls it an error or a warning.
    pub level: Level,
    /// What the checker is called: the name of the program b4 ran.
    pub checker: String,
    /// The file it is about, as the patch names it, when it names one.
    pub file: Option<String>,
    /// The line of that file, when it names one.
    pub line: Option<u32>,
    /// What it says, its own severity at the front: `ERROR: …`, `WARNING: …`.
    pub message: String,
}

impl Finding {
    fn read(painted: Option<Paint>, text: &str) -> Self {
        // b4 0.16+ emits built-in warnings (e.g. empty commit body) without a `<checker>: `
        // prefix; keep the text in `message` rather than putting the sentence in `checker`.
        let (checker, said) = text.split_once(": ").unwrap_or(("", text));
        let ((file, line), message) = place_of(said);
        // Without its paint b4's word for it is in the text: anything with an error in it is
        // a failure, the rest a warning.
        let level = match painted {
            Some(Paint::Fail) => Level::Error,
            Some(_) => Level::Warning,
            None if said.contains("ERROR: ") => Level::Error,
            None => Level::Warning,
        };
        Self {
            level,
            checker: checker.to_string(),
            file: file.map(str::to_string),
            line,
            message: message.to_string(),
        }
    }

    /// Where it can be opened: the file and the line, when it names both.
    pub fn place(&self) -> Option<(&str, u32)> {
        Some((self.file.as_deref()?, self.line?))
    }
}

/// How bad the checker calls what it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Warning,
    Error,
}

/// What b4 counted at the end: the patches that passed, and then the warnings and the errors
/// — one for each thing the checker said, not for each patch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted {
    pub passed: usize,
    pub warnings: usize,
    pub errors: usize,
}

impl Counted {
    /// What b4 counted, from the line it ends with: `Success: 1, Warning: 2, Error: 1`.
    fn read(text: &str) -> Option<Self> {
        let counted = text.strip_prefix("Success: ")?;
        let mut numbers = counted.split(", ").map(|said| {
            said.rsplit_once(' ')
                .map_or(said, |(_, number)| number)
                .parse::<usize>()
                .ok()
        });
        let mut next = || numbers.next().flatten();
        Some(Self {
            passed: next()?,
            warnings: next()?,
            errors: next()?,
        })
    }

    fn and(self, patch: &Checked) -> Self {
        match patch.verdict() {
            Verdict::Pass => Self {
                passed: self.passed + 1,
                ..self
            },
            Verdict::Warn => Self {
                warnings: self.warnings + 1,
                ..self
            },
            Verdict::Fail => Self {
                errors: self.errors + 1,
                ..self
            },
        }
    }
}

/// The colour b4 paints a mark with, which says what the mark means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Paint {
    Pass,
    Warning,
    Fail,
}

/// b4's mark at the start of a line, when the line starts with one: how it was painted, and
/// what follows it. b4 writes the mark as a bullet inside terminal colour codes; a line
/// under a patch starts with two spaces before it.
fn mark(indented: &str) -> (Option<Paint>, &str) {
    let line = indented.trim_start();
    let (codes, rest): (Option<&str>, &str) = match line.strip_prefix("\x1b[") {
        Some(codes) => match codes.split_once('m') {
            Some((codes, rest)) => (Some(codes), rest),
            // A colour code cut off is no mark.
            None => return (None, line),
        },
        None => (None, line),
    };
    let Some(after) = rest.strip_prefix('\u{25cf}') else {
        return (None, line);
    };
    let rest = after.strip_prefix("\x1b[0m").unwrap_or(after);
    let painted = match codes {
        Some("32") => Paint::Pass,
        Some("31") => Paint::Warning,
        // The failures blink.
        Some("31;5") => Paint::Fail,
        Some(_) => return (None, line),
        None => return (None, rest),
    };
    (Some(painted), rest)
}

/// The line without the terminal colour codes in it.
fn unpainted(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, after)) = rest.split_once("\x1b[") {
        plain.push_str(before);
        match after.split_once('m') {
            Some((_, following)) => rest = following,
            None => {
                plain.push_str("\x1b[");
                plain.push_str(after);
                return plain;
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// The patch a line is about, when the line is the one b4 writes above what the checker said
/// of a patch: the start of its commit's hash, and its subject.
fn patch_of(text: &str) -> Option<(&str, &str)> {
    let (commit, subject) = text.split_once(": ")?;
    ((7..=40).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit()))
        .then_some((commit, subject))
}

/// Where a finding is and what it says. The checker names a line as `file:line:` before what
/// it says of it, or as `line:` alone; a command of the person's own may say anything.
fn place_of(said: &str) -> ((Option<&str>, Option<u32>), &str) {
    match said.split_once(": ") {
        Some((place, message)) if is_line(place) => ((None, place.parse().ok()), message),
        Some((place, message)) => match place.rsplit_once(':') {
            Some((file, line)) if !file.is_empty() && is_line(line) => {
                ((Some(file), line.parse().ok()), message)
            }
            _ => ((None, None), said),
        },
        None => ((None, None), said),
    }
}

fn is_line(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) && text.parse::<u32>().is_ok()
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    const RED: &str = "\x1b[31m\u{25cf}\x1b[0m";
    const BLINKING_RED: &str = "\x1b[31;5m\u{25cf}\x1b[0m";
    const GREEN: &str = "\x1b[32m\u{25cf}\x1b[0m";

    /// What b4 0.14 said of a series of two patches, as it wrote it on standard error.
    fn said() -> String {
        format!(
            "Checking patches using:\n  /home/ada/linux/scripts/checkpatch.pl -q --terse --no-summary --mailback --showfile\n---\n\
             {BLINKING_RED} 216671b14da8: frobnicator: check the return value\n  \
             {RED} checkpatch.pl: a.c:2: WARNING: line over 100 characters\n  \
             {BLINKING_RED} checkpatch.pl: a.c:4: ERROR: do not use C99 // comments\n  \
             {RED} checkpatch.pl: 6: WARNING: added, moved or deleted file(s), does MAINTAINERS need updating?\n\
             {GREEN} d0e8a31a20c1: frob: poll instead\n---\n\nSuccess: 1, Warning: 2, Error: 1\n"
        )
    }

    #[test]
    fn what_b4_said_of_each_patch_is_read_from_its_marks() {
        let checks = Checks::read(&said());

        assert_eq!(
            checks.patches,
            vec![
                Checked {
                    commit: String::from("216671b14da8"),
                    subject: String::from("frobnicator: check the return value"),
                    findings: vec![
                        Finding {
                            level: Level::Warning,
                            checker: String::from("checkpatch.pl"),
                            file: Some(String::from("a.c")),
                            line: Some(2),
                            message: String::from("WARNING: line over 100 characters"),
                        },
                        Finding {
                            level: Level::Error,
                            checker: String::from("checkpatch.pl"),
                            file: Some(String::from("a.c")),
                            line: Some(4),
                            message: String::from("ERROR: do not use C99 // comments"),
                        },
                        Finding {
                            level: Level::Warning,
                            checker: String::from("checkpatch.pl"),
                            file: None,
                            line: Some(6),
                            message: String::from(
                                "WARNING: added, moved or deleted file(s), does MAINTAINERS need updating?"
                            ),
                        },
                    ],
                },
                Checked {
                    commit: String::from("d0e8a31a20c1"),
                    subject: String::from("frob: poll instead"),
                    findings: Vec::new(),
                },
            ]
        );
        assert_eq!(
            checks.counted,
            Some(Counted {
                passed: 1,
                warnings: 2,
                errors: 1
            })
        );
        assert_eq!(checks.counted(), checks.counted.expect("b4 counted them"));
        assert_eq!(
            checks
                .patches
                .iter()
                .map(Checked::verdict)
                .collect::<Vec<_>>(),
            vec![Verdict::Fail, Verdict::Pass]
        );
        assert!(checks.complaint().is_none());
        assert_eq!(checks.patches[0].findings[1].place(), Some(("a.c", 4)));
        assert_eq!(checks.patches[0].findings[2].place(), None);
    }

    #[test]
    fn what_is_said_has_no_terminal_colour_codes_in_it() {
        let said = Checks::read(&said()).said;

        assert!(!said.contains('\x1b'), "{said:?}");
        assert!(
            said.contains("\u{25cf} 216671b14da8: frobnicator: check the return value\n"),
            "{said:?}"
        );
        assert!(
            said.contains("  \u{25cf} checkpatch.pl: a.c:4: ERROR: do not use C99 // comments\n"),
            "{said:?}"
        );
        assert!(
            said.ends_with("Success: 1, Warning: 2, Error: 1\n"),
            "{said:?}"
        );
    }

    #[test]
    fn without_its_marks_a_failure_is_what_says_error() {
        let checks = Checks::read(
            "---\n\u{25cf} 216671b14da8: frob: a thing\n  \u{25cf} lint: drivers/frob.c:41: ERROR: locks the device\n  \u{25cf} lint: drivers/frob.c:44: warning: spacing\n---\n",
        );

        let findings = &checks.patches[0].findings;
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].level, Level::Error);
        assert_eq!(findings[0].place(), Some(("drivers/frob.c", 41)));
        assert_eq!(findings[1].level, Level::Warning);
        // Counted by hand when b4 did not get that far.
        assert_eq!(checks.counted, None);
        assert_eq!(
            checks.counted(),
            Counted {
                passed: 0,
                warnings: 0,
                errors: 1
            }
        );
    }

    #[test]
    fn a_subject_with_a_colon_and_a_path_with_spaces_keep_their_place() {
        let checks = Checks::read(
            "---\n\u{25cf} 0123456789ab: net: frob: reset the device\n  \u{25cf} checkpatch.pl: drivers/net/my frob.c:12: WARNING: foo\n---\n",
        );

        assert_eq!(checks.patches[0].subject, "net: frob: reset the device");
        assert_eq!(
            checks.patches[0].findings[0].place(),
            Some(("drivers/net/my frob.c", 12))
        );
    }

    #[test]
    fn what_a_command_of_the_person_s_own_says_is_kept_as_it_is() {
        let checks = Checks::read(concat!(
            "---\n",
            "\u{25cf} 216671b14da8: frob: a thing\n",
            "  \u{25cf} mycheck: Exited with error code 2\n",
            "  \u{25cf} mycheck: found 3 problems\n",
            "  \u{25cf} mycheck: WARNING: check the usual suspects\n",
            "---\n",
        ));

        let findings = &checks.patches[0].findings;
        assert_eq!(
            findings
                .iter()
                .map(|finding| (finding.level, finding.place(), finding.message.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (Level::Warning, None, "Exited with error code 2"),
                (Level::Warning, None, "found 3 problems"),
                (Level::Warning, None, "WARNING: check the usual suspects"),
            ]
        );
    }

    #[test]
    fn a_builtin_b4_warning_without_a_checker_prefix_keeps_its_message() {
        let checks = Checks::read(concat!(
            "---\n",
            "\u{25cf} 216671b14da8: frob: a thing\n",
            "  \u{25cf} Commit message body is empty, but there is text below the \"---\" cutline\n",
            "---\n",
        ));
        let finding = &checks.patches[0].findings[0];
        assert_eq!(finding.level, Level::Warning);
        assert_eq!(finding.checker, "");
        assert_eq!(finding.place(), None);
        assert_eq!(
            finding.message,
            "Commit message body is empty, but there is text below the \"---\" cutline"
        );
    }

    #[test]
    fn a_refusal_is_b4_s_words_whole() {
        let checks = Checks::read("Not able to find checkpatch and no custom command defined.\n");

        assert!(checks.patches.is_empty());
        assert_eq!(
            checks.complaint().as_deref(),
            Some("Not able to find checkpatch and no custom command defined.")
        );
        // Nothing to show is nothing said.
        assert_eq!(Checks::read("").complaint(), Some(String::new()));
    }

    #[test]
    fn a_check_is_json_in_this_shape() {
        let checks = Checks::read(&said());
        let json = serde_json::to_string(&checks).expect("it is written");

        assert!(
            json.starts_with(concat!(
                r#"{"patches":[{"commit":"216671b14da8","subject":"frobnicator: check the return value","#,
                r#""findings":[{"level":"warning","checker":"checkpatch.pl","file":"a.c","line":2,"message":"WARNING: line over 100 characters"},"#,
            )),
            "{json}"
        );
        assert!(json.contains(r#""file":null,"line":6"#), "{json}");
        assert!(
            json.contains(r#""counted":{"passed":1,"warnings":2,"errors":1}"#),
            "{json}"
        );
        let back: Checks = serde_json::from_str(&json).expect("it is read back");
        assert_eq!(back, checks);
    }

    #[test]
    fn a_colour_code_that_is_cut_off_is_left_as_it_was_written() {
        assert_eq!(unpainted("a\x1b[31"), "a\x1b[31");
        assert_eq!(unpainted("\x1b[31;5m\u{25cf}\x1b[0m x"), "\u{25cf} x");
        assert_eq!(
            mark("\x1b[90m\u{25cf}\x1b[0m pending"),
            (None, "\x1b[90m\u{25cf}\x1b[0m pending")
        );
        assert_eq!(mark("plain"), (None, "plain"));
    }
}
