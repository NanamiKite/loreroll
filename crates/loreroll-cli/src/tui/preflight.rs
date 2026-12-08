//! Pre-flight panel interaction: checks, cover letter editing, preview generation, and editor handoff.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use loreroll_core::Error;
use loreroll_core::action;
use loreroll_core::checks::Finding;
use loreroll_core::cover;
use loreroll_core::editor;
use loreroll_core::git::Git;
use loreroll_core::local::Series;
use loreroll_core::model::ActionStep;
use loreroll_core::preflight::{self, Fix};

use super::app::{Action, After, App, Before, Mode};
use super::flight::Flight;
use super::worker::{Carried, Checked, Job, Letter, Wrote};

impl App {
    /// Whether the panel can be stood over the page: b4 is asked of it first, one thing at a
    /// time. `Err` says why not.
    pub(super) fn panel_opens(&self) -> Result<(), String> {
        self.idle()?;
        self.held()
            .map(|_| ())
            .ok_or_else(|| String::from("no series is shown"))
    }

    /// Stands the panel over the page: what is done about the series shown before it is
    /// sent. b4 is asked first what the checker said of the patches.
    pub(super) fn fly(&mut self) {
        let Some((dir, series)) = self.held() else {
            return;
        };
        let mut flight = Flight::of(&series);
        flight.asking_checks();
        self.offer = None;
        self.flight = Some(flight);
        self.remark = None;
        self.give(Job::Check {
            dir,
            series: Box::new(series),
        });
    }

    /// Asks b4 what the checker said of the patches.
    pub(super) fn check(&mut self) {
        let Some((dir, series)) = self.held() else {
            return;
        };
        if let Some(flight) = &mut self.flight {
            flight.asking_checks();
        }
        self.give(Job::Check {
            dir,
            series: Box::new(series),
        });
    }

    /// b4's answer about the patches: the panel says what the checker said, or why b4 could
    /// not check.
    pub(super) fn checked(&mut self, answer: Checked) {
        if let Some(flight) = self
            .flight
            .as_mut()
            .filter(|flight| flight.branch == answer.branch)
        {
            flight.checked(answer.result);
        }
    }

    /// b4's answer about the cover letter: what it said stays with the tab. As the letter was
    /// rewritten, the series is read again.
    pub(super) fn carried(&mut self, carried: Carried) {
        let Carried {
            branch,
            did,
            result,
        } = carried;
        let result = match result {
            Ok(words) => {
                self.read_again();
                Ok(words)
            }
            Err(why) => Err(why),
        };
        let Some(flight) = self
            .flight
            .as_mut()
            .filter(|flight| flight.branch == branch)
        else {
            return;
        };
        match result {
            Err(why) => flight.remark = Some(why),
            Ok(words) => {
                flight.stale();
                match did {
                    Letter::Collect => flight.collected(words),
                    Letter::Write => {
                        flight.remark = Some(if words.is_empty() {
                            String::from("the cover letter is written as marked.")
                        } else {
                            format!("the cover letter is written as marked. b4 said:\n{words}")
                        })
                    }
                }
            }
        }
    }

    /// b4's answer about what would go out: the messages as it wrote them, or why it wrote
    /// none.
    pub(super) fn wrote(&mut self, answer: Wrote) {
        if let Some(flight) = self
            .flight
            .as_mut()
            .filter(|flight| flight.branch == answer.branch)
        {
            flight.wrote(answer.answer);
        }
    }

    /// Whether b4 can be asked to do `did` with the cover letter of the series shown; `Err`
    /// says why not.
    pub(super) fn letter_askable(&self, did: Letter) -> Result<(), String> {
        self.idle()?;
        if did == Letter::Write
            && self
                .flight
                .as_ref()
                .is_some_and(|flight| flight.kept().iter().all(|kept| *kept))
        {
            return Err(String::from(
                "every recipient is kept: the letter is as it goes out.",
            ));
        }
        Ok(())
    }

    /// Has b4 do `did` with the cover letter of the series shown, taking it as marked by the
    /// place of each recipient in what the letter names.
    pub(super) fn with_the_letter(&mut self, did: Letter) {
        let Some((dir, series, kept)) = self.held().and_then(|(dir, series)| {
            self.flight
                .as_ref()
                .map(|flight| (dir, series, flight.kept().to_vec()))
        }) else {
            return;
        };
        if let Some(flight) = &mut self.flight {
            flight.remark = None;
        }
        self.give(Job::Cover {
            dir,
            series: Box::new(series),
            did,
            kept,
        });
    }

    /// Has b4 write the messages out as they would go out, signing them or not as the panel
    /// says.
    pub(super) fn write_out(&mut self) {
        let Some((dir, series, sign)) = self.held().and_then(|(dir, series)| {
            self.flight
                .as_ref()
                .map(|flight| (dir, series, flight.sign()))
        }) else {
            return;
        };
        if let Some(flight) = &mut self.flight {
            flight.asking_to_write();
        }
        self.give(Job::WriteOut {
            dir,
            series: Box::new(series),
            sign,
        });
    }

    /// Has b4 sign no longer, or as configured again: what was written out stood for the one
    /// before, and is written out again.
    pub(super) fn not_signing(&mut self) {
        if let Some(flight) = &mut self.flight {
            flight.toggle_sign();
        }
        self.write_out();
    }

    /// Whether there is a command to copy: b4 wrote the messages out. `Err` says why not.
    pub(super) fn written_out(&self) -> Result<(), String> {
        self.idle()?;
        if self.flight.as_ref().is_some_and(Flight::is_written_out) {
            Ok(())
        } else {
            Err(String::from(
                "b4 has not written the messages out: r asks b4.",
            ))
        }
    }

    /// Whether the finding under the mark can be opened in the editor; `Err` says why not.
    pub(super) fn finding_openable(&self) -> Result<(), String> {
        self.idle()?;
        self.flight
            .as_ref()
            .and_then(Flight::finding)
            .map(|_| ())
            .ok_or_else(|| String::from("no finding is under the mark"))
    }

    /// Whether there is a recipient under the mark of the cover letter, to keep or to drop;
    /// `Err` says why not.
    pub(super) fn recipient_under_the_mark(&self) -> Result<bool, String> {
        self.flight
            .as_ref()
            .and_then(Flight::recipient_under_the_mark)
            .ok_or_else(|| String::from("no recipient is under the mark"))
    }

    /// Whether the message under the mark is there to be shown as b4 wrote it; `Err` says
    /// what b4 is at, or why there is none.
    pub(super) fn message_openable(&self) -> Result<(), String> {
        self.flight
            .as_ref()
            .ok_or_else(|| String::from("the panel is not up"))?
            .message_openable()
    }

    /// Opens the finding under the mark in the editor, at its line. The patch is stopped at
    /// first, as the checker saw it; what the editor changes in it is folded in once the editor
    /// is done.
    pub(super) fn fix_finding(&mut self) -> Action {
        let found = self.held().and_then(|(dir, series)| {
            let (patch, finding) = self.flight.as_ref()?.finding()?;
            Some((dir, series, patch, finding.clone()))
        });
        let Some((dir, series, patch, finding)) = found else {
            return Action::None;
        };
        match stopped_at(&dir, &series, patch, &finding) {
            Ok((fix, env)) => {
                let open = fix.open.clone();
                self.after = Some(After::Fix(Box::new(fix)));
                Action::Before(Before { step: open, env })
            }
            Err(why) => {
                self.says(why);
                Action::None
            }
        }
    }

    /// Opens the cover letter in the editor, by way of b4.
    pub(super) fn edit_letter(&mut self) -> Action {
        let Some((dir, series)) = self.held() else {
            return Action::None;
        };
        match letter_opened(&dir, &series) {
            Ok((step, env)) => {
                self.after = Some(After::Letter);
                Action::Before(Before { step, env })
            }
            Err(why) => {
                self.says(why);
                Action::None
            }
        }
    }

    /// What goes on once the step that ran before the person came back, however it ended.
    pub(super) fn came_back(&mut self, before: Before, answer: Result<Option<i32>, Error>) {
        let answer = answer
            .map_err(|error| error.to_string())
            .and_then(|status| match status {
                Some(0) => Ok(()),
                status => Err(crate::ended_with(&before.step, status, "").to_string()),
            });
        match self.after.take() {
            Some(After::Fix(fix)) => self.resumed(&fix, answer),
            Some(After::Letter) => {
                self.read_again();
                if let Some(flight) = &mut self.flight {
                    flight.stale();
                    flight.remark = Some(match answer {
                        Ok(()) => String::from("the cover letter is as the editor left it."),
                        Err(why) => why,
                    });
                }
            }
            None => {
                if let Err(why) = answer {
                    self.says(why);
                }
            }
        }
    }

    /// The editor is done with the patch, whatever came of the editor: what it left is folded
    /// into the patch and the patches after it put back on top. Then b4 is asked what the
    /// checker says now, and the series is read again.
    fn resumed(&mut self, fix: &Fix, edited: Result<(), String>) {
        let Mode::Bench(bench) = &self.mode else {
            return;
        };
        let dir = bench.root().to_path_buf();
        let worktree = fix.stop.cwd.clone();
        let back = (|| {
            let git = Git::at(&dir).map_err(|error| error.to_string())?;
            let plan = fix.resume(&git).map_err(|error| error.to_string())?;
            // The terminal is the person's still, and what follows may take a while.
            let mut out = io::stdout().lock();
            let _ = writeln!(out, "\nloreroll: {}", plan.title);
            action::carry_out(&plan, git.environment()).map_err(|error| error.to_string())
        })();
        let mut said = String::from("the patch is as the editor left it.");
        if let Err(why) = edited {
            said = format!("{said} The editor did not end well: {why}");
        }
        match back {
            Ok(None) => {}
            Ok(Some(answer)) => {
                said = format!(
                    "git stopped putting the series back on its branch. See to it in {} — \
                     `git rebase --continue`, or `git rebase --abort` to have the branch as \
                     it was:\n{}",
                    worktree.display(),
                    crate::words_of(&answer)
                );
            }
            Err(why) => {
                said = format!(
                    "{why}\nThe patch is checked out still, apart from the branch: in {}, \
                     `git checkout` of the branch is the way back.",
                    worktree.display()
                );
            }
        }
        if let Some(flight) = &mut self.flight {
            flight.stale();
            flight.remark = Some(said);
        }
        self.check();
        self.read_again();
    }
}
/// The patch a finding is about, stopped at in the work tree of the series, with the finding
/// ready to be opened in the editor: the patch is checked out as the checker saw it. `Err`
/// says why not, and nothing was changed.
fn stopped_at(
    dir: &Path,
    series: &Series,
    patch: usize,
    finding: &Finding,
) -> Result<(Fix, BTreeMap<OsString, OsString>), String> {
    let git = Git::at(dir).map_err(|error| error.to_string())?;
    let editor = editor::of(&git, std::env::var_os("EDITOR").as_deref());
    let fix =
        preflight::stop_at(&git, series, patch, finding, &editor).map_err(|why| why.to_string())?;
    let env = git.environment().clone();
    let answer = action::execute(&fix.stop, &env).map_err(|error| error.to_string())?;
    if answer.status != Some(0) {
        return Err(
            crate::ended_with(&fix.stop, answer.status, &crate::words_of(&answer)).to_string(),
        );
    }
    Ok((fix, env))
}

/// The step that opens the cover letter of the series in the editor, by way of b4, with the
/// environment every program run for the repository finds.
fn letter_opened(
    dir: &Path,
    series: &Series,
) -> Result<(ActionStep, BTreeMap<OsString, OsString>), String> {
    let git = Git::at(dir).map_err(|error| error.to_string())?;
    let editor = editor::of(&git, std::env::var_os("EDITOR").as_deref());
    let step = cover::edit(series, &editor).map_err(|refusal| refusal.to_string())?;
    Ok((step, git.environment().clone()))
}
