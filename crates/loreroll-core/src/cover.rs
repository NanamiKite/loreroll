//! The cover letter of a series: whom it names, how b4 collects them, and how the letter is
//! changed — by hand in the editor, or as marked.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use crate::Error;
use crate::b4::Refusal;
use crate::editor;
use crate::git::Git;
use crate::local::Series;
use crate::model::{ActionPlan, ActionStep, Risk};

/// Whom the series is to go, as the cover letter names them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recipient {
    pub tag: Tag,
    /// The address as the letter writes it: `Name <address>`, or the address alone.
    pub address: String,
}

/// How the letter addresses someone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tag {
    To,
    Cc,
}

impl Tag {
    fn of(word: &str) -> Option<Self> {
        [(Self::To, "to"), (Self::Cc, "cc")]
            .into_iter()
            .find(|(_, named)| word.eq_ignore_ascii_case(named))
            .map(|(tag, _)| tag)
    }
}

/// The recipients the cover letter of the series names, as it goes out: the `To:` and `Cc:`
/// among the trailers of its last paragraph, where b4 and every mailing list read them.
pub fn recipients(series: &Series) -> Vec<Recipient> {
    let lines: Vec<&str> = series.cover.lines.iter().map(String::as_str).collect();
    lines[trailer_block(&lines)]
        .iter()
        .filter_map(|line| recipient_in(line))
        .collect()
}

/// Where the trailer block of a letter is among its lines: its last paragraph that says
/// anything, where b4 and every mailing list read whom it goes to. Empty lines after it — the
/// letter as b4 edits it ends with them, before its tracking — are of no paragraph.
fn trailer_block(lines: &[&str]) -> Range<usize> {
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map_or(0, |at| at + 1);
    let from = lines[..end]
        .iter()
        .rposition(|line| line.trim().is_empty())
        .map_or(0, |at| at + 1);
    from..end
}

/// The recipient a line of the letter names, when it is a `To:` or a `Cc:`.
fn recipient_in(line: &str) -> Option<Recipient> {
    let (tag, address) = line.split_once(':')?;
    let address = address.trim();
    (!address.is_empty()).then_some(Recipient {
        tag: Tag::of(tag.trim())?,
        address: address.to_string(),
    })
}

/// What has b4 collect into the cover letter the addresses the patches name: the series' own
/// from the configuration, and whom the tree's `get_maintainer.pl` names for each patch. What
/// the letter names already stays. The cover letter is rewritten, and with it every commit
/// after it.
pub fn collect(series: &Series) -> Result<ActionPlan, Refusal> {
    let worktree = series.worktree.as_deref().ok_or(Refusal::UncheckedOut)?;
    Ok(ActionPlan {
        title: String::from("collect into the cover letter whom the series goes to"),
        steps: vec![prep(
            worktree,
            "--auto-to-cc",
            "b4 prep --auto-to-cc: collects into the cover letter whom the patches name",
        )],
    })
}

/// The cover letter opened in the editor, by way of b4: `b4 prep --edit-cover`, with `editor`
/// where b4 asks git for it. Run where the person sees it.
pub fn edit(series: &Series, editor: &[String]) -> Result<ActionStep, Refusal> {
    let worktree = series.worktree.as_deref().ok_or(Refusal::UncheckedOut)?;
    Ok(editor::taking_over(
        prep(
            worktree,
            "--edit-cover",
            "b4 prep --edit-cover: opens the cover letter in the editor",
        ),
        editor,
    ))
}

/// The cover letter as it is to be, kept in a file of its own until b4 has taken it.
#[derive(Debug)]
pub struct Draft {
    /// Kept so that the file is there for as long as b4 may take it.
    #[allow(dead_code)]
    kept: TempDir,
    file: PathBuf,
}

/// The cover letter of the series with `kept` — by the place of each in [`recipients`] — of
/// its recipients, and no other. Everything else in it stays as it is, the notes b4 shows
/// while it is edited included.
pub fn draft(git: &Git, series: &Series, kept: &[bool]) -> Result<Draft, Error> {
    let letter = git.letter(&series.cover.commit)?;
    let as_marked = marked(&letter, kept).map_err(|message| Error::Branch {
        branch: series.branch.clone(),
        message,
    })?;
    let held = tempfile::tempdir().map_err(|error| Error::Io {
        context: String::from("a place for the cover letter as it is to be"),
        source: error,
    })?;
    let file = held.path().join("cover");
    std::fs::write(&file, as_marked).map_err(|error| Error::Io {
        context: String::from("writing the cover letter as it is to be"),
        source: error,
    })?;
    Ok(Draft { kept: held, file })
}

/// The letter with the recipients `kept` answers for by place, and no other line changed: one
/// named twice goes from the place not kept and stays in the other. As b4 hands the letter
/// over, nothing follows its last word: b4 sees when nothing changed. `Err` when `kept` does
/// not answer for each recipient the letter names.
fn marked(letter: &str, kept: &[bool]) -> Result<String, String> {
    let lines: Vec<&str> = letter.lines().collect();
    let places: Vec<usize> = trailer_block(&lines)
        .filter(|at| recipient_in(lines[*at]).is_some())
        .collect();
    if places.len() != kept.len() {
        return Err(format!(
            "names {} recipients, and {} were answered for",
            places.len(),
            kept.len()
        ));
    }
    let dropped: Vec<usize> = places
        .iter()
        .zip(kept)
        .filter(|(_, kept)| !**kept)
        .map(|(at, _)| *at)
        .collect();
    Ok(lines
        .iter()
        .enumerate()
        .filter(|(at, _)| !dropped.contains(at))
        .map(|(_, line)| *line)
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string())
}

impl Draft {
    /// What has b4 take the draft for the cover letter: `b4 prep --edit-cover`, with the
    /// editor taken over by one that puts the draft where b4 looks. The cover letter is
    /// rewritten, and with it every commit after it.
    pub fn write(&self, series: &Series) -> Result<ActionPlan, Refusal> {
        let worktree = series.worktree.as_deref().ok_or(Refusal::UncheckedOut)?;
        Ok(ActionPlan {
            title: String::from("write the cover letter as marked"),
            steps: vec![editor::taking_over(
                prep(
                    worktree,
                    "--edit-cover",
                    "b4 prep --edit-cover: takes the cover letter as marked",
                ),
                &["cp".to_string(), self.file.display().to_string()],
            )],
        })
    }

    /// Whether the cover letter of the series is the draft now, as the branch holds it: what
    /// `b4` says of taking it is checked against what it wrote.
    pub fn taken(&self, git: &Git, series: &Series) -> Result<bool, Error> {
        let Some(now) = git.cover_of(&series.branch)? else {
            return Ok(false);
        };
        let drafted = std::fs::read_to_string(&self.file).map_err(|error| Error::Io {
            context: String::from("reading the cover letter as it was to be"),
            source: error,
        })?;
        Ok(git.letter(&now.commit)?.trim_end() == drafted.trim_end())
    }
}

/// `b4 prep` with `argument` in the work tree of the series, changing the cover letter.
fn prep(worktree: &Path, argument: &str, summary: &str) -> ActionStep {
    ActionStep {
        argv: ["b4", "prep", argument].map(String::from).to_vec(),
        stdin: None,
        cwd: worktree.to_path_buf(),
        env: BTreeMap::new(),
        risk: Risk::LocalMutate,
        summary: String::from(summary),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::git::Cover;

    /// The cover letter of a series whose trailers are `trailers`.
    fn series(trailers: &[&str]) -> Series {
        Series {
            branch: String::from("b4/probe"),
            cover: Cover {
                commit: String::from("cover"),
                parent: Some(String::from("base")),
                lines: [
                    ["probe: a series", "", "The series does a thing.", ""].as_slice(),
                    trailers,
                ]
                .concat()
                .iter()
                .map(|line| line.to_string())
                .collect(),
                tracking: Default::default(),
            },
            base_commit: None,
            tip: String::from("tip"),
            patches: Vec::new(),
            worktree: None,
            dirty: false,
            sent: Vec::new(),
            said: None,
            unsaid: None,
            known: true,
        }
    }

    fn to(address: &str) -> Recipient {
        Recipient {
            tag: Tag::To,
            address: address.to_string(),
        }
    }

    fn cc(address: &str) -> Recipient {
        Recipient {
            tag: Tag::Cc,
            address: address.to_string(),
        }
    }

    #[test]
    fn the_recipients_are_the_to_and_cc_of_the_last_paragraph() {
        let named = series(&[
            "To: Alice <alice@example.org>",
            "Cc: List <list@example.org>",
            "Reviewed-by: Rev <rev@example.org>",
            "To: nobody",
        ]);

        assert_eq!(
            recipients(&named),
            vec![
                to("Alice <alice@example.org>"),
                cc("List <list@example.org>"),
                to("nobody"),
            ]
        );
        // A paragraph of prose after them is no trailer block.
        assert!(recipients(&series(&["To: Alice <alice@example.org>", "", "Thanks."])).is_empty());
        assert!(recipients(&series(&[])).is_empty());
    }

    #[test]
    fn a_recipient_named_twice_goes_where_not_kept_and_stays_where_kept() {
        let letter = [
            "probe: a series",
            "",
            "The series does a thing.",
            "",
            "Cc: List <list@example.org>",
            "",
            "To: Alice <alice@example.org>",
            "Cc: List <list@example.org>",
            "To: Alice <alice@example.org>",
            "Signed-off-by: Probe <probe@example.org>",
        ]
        .join("\n");
        let mut named = series(&[]);
        named.cover.lines = letter.split('\n').map(str::to_string).collect();
        assert_eq!(
            recipients(&named),
            vec![
                to("Alice <alice@example.org>"),
                cc("List <list@example.org>"),
                to("Alice <alice@example.org>"),
            ]
        );

        // The third goes and the first stays; what the body says stays too.
        assert_eq!(
            marked(&letter, &[true, true, false]).expect("each is answered for"),
            "probe: a series\n\
             \n\
             The series does a thing.\n\
             \n\
             Cc: List <list@example.org>\n\
             \n\
             To: Alice <alice@example.org>\n\
             Cc: List <list@example.org>\n\
             Signed-off-by: Probe <probe@example.org>"
        );
        // The first goes and the third stays.
        assert_eq!(
            marked(&letter, &[false, true, true]).expect("each is answered for"),
            "probe: a series\n\
             \n\
             The series does a thing.\n\
             \n\
             Cc: List <list@example.org>\n\
             \n\
             Cc: List <list@example.org>\n\
             To: Alice <alice@example.org>\n\
             Signed-off-by: Probe <probe@example.org>"
        );
        assert_eq!(
            marked(&letter, &[true]).expect_err("two are not answered for"),
            "names 3 recipients, and 1 were answered for"
        );
    }

    #[test]
    fn without_a_work_tree_nothing_is_done_to_the_letter() {
        let named = series(&["To: Alice <alice@example.org>"]);

        assert!(matches!(collect(&named), Err(Refusal::UncheckedOut)));
        assert!(matches!(
            edit(&named, &[String::from("editor")]),
            Err(Refusal::UncheckedOut)
        ));
    }
}
