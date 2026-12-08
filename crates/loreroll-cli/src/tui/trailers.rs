//! Trailers collection overlay (`Offer`) and trailer application actions.

use std::sync::{Arc, PoisonError};

use loreroll_core::b4::Collected;
use loreroll_core::model::{ActionPlan, LoreLocator};
use loreroll_core::review::Mailbox;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph};

use super::app::{App, Mode};
use super::render;
use super::worker::{Asked, Job};

/// What b4 said of the trailers of a series' review, over the page, and what adds what it
/// found.
pub(super) struct Offer {
    /// Of the series on this branch.
    pub(super) branch: String,
    pub(super) version: u32,
    /// b4's words.
    pub(super) said: String,
    /// What adds the trailers, when there are some to add and they were not added.
    pub(super) apply: Option<ActionPlan>,
    /// How far `said` is scrolled.
    pub(super) top: u16,
}

impl Offer {
    /// What the box shows: b4's words, and the command that adds what it found.
    pub(super) fn text(&self) -> String {
        let Some([step]) = self.apply.as_ref().map(|plan| plan.steps.as_slice()) else {
            return self.said.clone();
        };
        format!(
            "{}\n\ny adds them to the patches, running in {}:\n{}",
            self.said,
            step.cwd.display(),
            step.shown()
        )
    }
}
impl App {
    /// What is asked of b4 about the trailers of the review the page shows: of which version,
    /// and from which thread. `Err` says why nothing is.
    pub(super) fn trailers_asked(&self) -> Result<(u32, LoreLocator), String> {
        self.idle()?;
        let (_, series) = self
            .held()
            .ok_or_else(|| String::from("no series is shown"))?;
        // Of the version whose review the page shows.
        let version = self
            .about
            .as_ref()
            .map(|(_, version)| *version)
            .or_else(|| series.last_sent())
            .ok_or_else(|| {
                format!(
                    "{} has not been sent yet: there is no review to collect trailers from",
                    series.branch
                )
            })?;
        let where_at = series
            .thread_of(version)
            .map_err(|error| error.to_string())?;
        Ok((version, where_at))
    }

    /// Asks b4 which trailers the review of the version shown collected. What comes of it is
    /// said in a box over the page.
    pub(super) fn ask_trailers(&mut self) {
        let Ok((version, where_at)) = self.trailers_asked() else {
            return;
        };
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let Some((dir, series)) = bench
            .current()
            .map(|series| (bench.root().to_path_buf(), series.clone()))
        else {
            return;
        };
        // The room for the mailbox is made here, before b4 is asked: it is the session's to
        // take away, however the session ends and whatever b4 is doing.
        let room = match Mailbox::room(&where_at) {
            Ok(room) => Arc::new(room),
            Err(error) => {
                self.remark = Some(error.to_string());
                return;
            }
        };
        self.posted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .hold(Arc::clone(&room));
        self.offer = Some(Offer {
            branch: series.branch.clone(),
            version,
            said: String::from("asking b4…"),
            apply: None,
            top: 0,
        });
        self.give(Job::Trailers {
            dir,
            series: Box::new(series),
            version,
            where_at,
            room,
            apply: false,
        });
    }

    /// b4's answer about the trailers of a series: the box over the page says what came of
    /// it, and offers to add what was found.
    pub(super) fn offered(&mut self, asked: Asked) {
        let Asked {
            branch,
            version,
            result,
        } = asked;
        let offer = |said: String, apply: Option<ActionPlan>| Offer {
            branch: branch.clone(),
            version,
            said,
            apply,
            top: 0,
        };
        self.offer = Some(match result {
            Ok(Collected::WouldAdd { listed, apply }) => offer(listed, Some(apply)),
            Ok(Collected::NothingToAdd) => {
                self.clear_room();
                offer(String::from("No trailer updates found."), None)
            }
            Ok(Collected::Done(said)) => {
                // The commits changed: what b4 and the branch say of the series is read
                // again.
                self.read_again();
                self.clear_room();
                offer(said, None)
            }
            Err(why) => {
                self.clear_room();
                offer(why, None)
            }
        });
    }

    /// Lets b4 add the trailers the box offers.
    pub(super) fn add_trailers(&mut self) {
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let Some(offer) = self.offer.as_mut() else {
            return;
        };
        // Offered once: b4 is not let to rewrite the branch twice.
        if offer.apply.take().is_none() {
            return;
        }
        let Some(series) = bench.named(&offer.branch).cloned() else {
            return;
        };
        let Ok(where_at) = series.thread_of(offer.version) else {
            return;
        };
        let version = offer.version;
        offer.said = String::from("adding the trailers…");
        // The room the offer was made from, with the mail b4 read.
        let room = self
            .posted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .room
            .clone();
        let Some(room) = room.filter(|room| room.holds(&where_at)) else {
            return;
        };
        let job = Job::Trailers {
            dir: bench.root().to_path_buf(),
            series: Box::new(series),
            version,
            where_at,
            room,
            apply: true,
        };
        self.give(job);
    }

    /// Scrolls what the box over the page says.
    pub(super) fn scroll_offer(&mut self, by: i16) {
        if let Some(offer) = self.offer.as_mut() {
            offer.top = offer.top.saturating_add_signed(by);
        }
    }

    /// Takes the room of the mailbox back once b4 is not adding: the offer is over, or the
    /// box was closed. While b4 adds it reads the mail, and the room stays until it is done.
    pub(super) fn clear_room(&mut self) {
        if !self.waits_for_b4() {
            self.posted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take_back();
        }
    }
}
/// A box of the given size in the middle of `around`.
pub(super) fn centered(around: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(around.width);
    let height = height.min(around.height);
    Rect {
        x: around.x + (around.width - width) / 2,
        y: around.y + (around.height - height) / 2,
        width,
        height,
    }
}

/// The box over the page that says what b4 found of the trailers of a series, and the command
/// that adds them.
pub(super) fn draw_offer(frame: &mut Frame, offer: &Offer, over: Rect) {
    let width = 100.min(over.width);
    let text = offer.text();
    let lines = render::wrap(&text, usize::from(width.saturating_sub(2)));
    let shown = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    // The box leaves a line above and below it.
    let height = shown.saturating_add(2).min(over.height.saturating_sub(2));
    // Scrolled no further than its last line.
    let top = offer
        .top
        .min(shown.saturating_sub(height.saturating_sub(2)));
    let area = centered(over, width, height);
    let lines: Vec<Line> = lines.iter().map(|line| Line::from(line.as_str())).collect();
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((top, 0))
            .block(Block::bordered().title(format!(
                " trailers of {}, review of v{} ",
                offer.branch, offer.version
            ))),
        area,
    );
}
