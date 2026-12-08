//! The terminal interface. A session leaves the terminal as it found it, however it ends: on
//! a key, on a signal, or on a panic. When the terminal goes, the session ends with it.

mod app;
mod bench;
mod flight;
mod keys;
mod preflight;
pub mod render;
mod term;
mod trailers;
mod view;
mod worker;

use std::io;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use loreroll_core::local::Series;
use loreroll_core::lore::{Cache, LoreClient, Revalidate};
use loreroll_core::model::{AnchorTarget, AnchoredThread, ThreadOrigin};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::{Frame, Terminal};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use self::app::{Action, App, Before, Input, Mode, Phase, inbox};
use self::bench::Bench;
use self::keys::{draw_commands, on_key};
use self::render::{Sheet, row_lines};
use self::term::{
    Came, IDLE_POLL, Keys, POLL, RawMode, WITH_THE_PERSON, before_the_person, showing,
};
use self::trailers::{centered, draw_offer};
use self::view::View;
use self::worker::{Job, Leaving, Message, Posted, unadded};
use crate::{Failure, report};

/// How a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The reader closed it.
    Quit,
    /// A signal ended it. The shell is given `128 + signal`, as for any program a signal
    /// stops, so that scripts see one.
    Signal(i32),
}

/// Shows the thread until the reader closes the interface.
///
/// The terminal is put back before this returns, panics included: a hook restores it first
/// and only then lets the panic be reported.
pub fn run(
    client: Arc<LoreClient>,
    source: ThreadOrigin,
    cache: Arc<Option<Cache>>,
    revalidate: Revalidate,
) -> Result<Outcome, Failure> {
    showing(client, cache, |client, cache| {
        session(Mode::Open { source }, revalidate, client, cache)
    })
}

/// Shows the workbench until the reader closes the interface: the series of the repository
/// around `dir`, the one on `branch` when it is named. Threads are kept in `cache`, over the
/// state file the ticks are kept in too. The terminal is given back as [`run`] does.
pub fn workbench(
    client: Arc<LoreClient>,
    dir: PathBuf,
    branch: Option<String>,
    cache: Cache,
    refresh: bool,
) -> Result<Outcome, Failure> {
    let bench = Bench::new(dir, branch, Some(cache.shared()));
    showing(client, Arc::new(Some(cache)), move |client, cache| {
        session(
            Mode::Bench(Box::new(bench)),
            asks_again(refresh),
            client,
            cache,
        )
    })
}

/// When a thread the cache holds is asked about again.
fn asks_again(refresh: bool) -> Revalidate {
    if refresh {
        Revalidate::Always
    } else {
        Revalidate::WhenStale
    }
}

fn session(
    mode: Mode,
    asks: Revalidate,
    client: Arc<LoreClient>,
    cache: Arc<Option<Cache>>,
) -> Result<Outcome, Failure> {
    // The signals are caught before the terminal is taken: one that lands in between would
    // end the program with the terminal still taken.
    let mut signals = Signals::new([SIGINT, SIGQUIT, SIGTERM, SIGHUP])?;
    let keys = Keys::of_stdin()?;
    enable_raw_mode()?;
    let _raw = RawMode;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let (tx, rx) = mpsc::channel();
    let signaled = tx.clone();
    thread::spawn(move || {
        for signal in signals.forever() {
            if signal == SIGINT && WITH_THE_PERSON.load(Ordering::Relaxed) {
                continue;
            }
            if signaled.send(Message::Signal(signal)).is_err() {
                break;
            }
        }
    });
    // One worker, one job at a time: neither b4 nor the archive is asked of at once.
    let (jobs, work) = mpsc::channel::<Job>();
    let posted = Arc::new(Mutex::new(Posted::default()));
    let worker = thread::spawn(move || {
        for job in work {
            job.run(&tx, &client, cache.as_ref().as_ref());
        }
    });
    let mut app = App::start(mode, asks, jobs, Arc::clone(&posted));
    // The room of the mailbox for b4 goes with the session, however it ends: by a key, a
    // signal, a failure or a panic. What b4 has open it goes on reading; the process is
    // ending anyway.
    let leaving = Leaving(Arc::clone(&posted));
    let outcome = shown(&mut terminal, &keys, &rx, &mut app);
    // b4 let to rewrite the commits, or to write into a room of the job's, is waited for:
    // ended with the session, the one would leave the branch between two states, and the
    // other the room behind.
    let unadded = if app.waits_for_b4() {
        drop(app);
        let _ = worker.join();
        unadded(&rx)
    } else {
        None
    };
    drop(leaving);
    // ratatui shows the cursor once more on its way out, and tells stderr when it cannot:
    // on a terminal that went both fail, and the telling is a panic. Nothing is left to
    // draw on it, so the drawing is not ended, only left.
    if keys.gone() {
        std::mem::forget(terminal);
    }
    match (outcome, unadded) {
        (Ok(_), Some(why)) => Err(Failure::Said(why)),
        (outcome, _) => outcome,
    }
}

/// Draws the page and answers the keys until the session ends.
fn shown(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    keys: &Keys,
    rx: &Receiver<Message>,
    app: &mut App,
) -> Result<Outcome, Failure> {
    loop {
        let waiting = app.is_waiting();
        let drawn = terminal.draw(|frame| draw(frame, app));
        let came = keys.came(if waiting { POLL } else { IDLE_POLL });
        // What could not be drawn on a terminal that went is no failure to tell of.
        if !matches!(came, Came::Gone) {
            drawn?;
        }
        // The session ends as on a hang-up when the terminal goes: it is one, and no signal
        // says so.
        let ended = match came {
            Came::Gone => Some(Outcome::Signal(SIGHUP)),
            Came::Said => match answered(app, keys)? {
                Turn::Ended(outcome) => Some(outcome),
                Turn::Runs(before) => {
                    before_the_person(terminal, keys, app, before)?;
                    None
                }
                Turn::Drawn => None,
                Turn::GoesOn => None,
            },
            Came::Nothing => None,
        };
        if let Some(outcome) = ended {
            return Ok(outcome);
        }
        if let Some(outcome) = inbox(rx, app)? {
            return Ok(outcome);
        }
    }
}

/// Answers what crossterm reads of the terminal until a key brings another mode, or nothing
/// is left: one read holds many keys, a paste. What comes back is what the keys came to:
/// nothing the loop has to see to, the session ending — on a key, or on the terminal going
/// —, or a step to run before the person first.
fn answered(app: &mut App, keys: &Keys) -> Result<Turn, Failure> {
    // The terminal is looked at once more before crossterm is asked each time: it may go
    // between the waiting and the asking, and crossterm would go round on it without end.
    // What is left of that is the moment between the looking and crossterm's reading.
    while !keys.gone() && event::poll(Duration::ZERO)? {
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let was = app.input();
        match on_key(app, key) {
            Action::None => {}
            Action::Quit => return Ok(Turn::Ended(Outcome::Quit)),
            Action::Before(before) => return Ok(Turn::Runs(before)),
        }
        // A key that brought another mode ends the answering: the page is drawn for
        // that mode before any key more is answered, so that no key is answered by a
        // mode the reader has not seen.
        if app.input() != was {
            return Ok(Turn::Drawn);
        }
    }
    // The same of a terminal that went while its keys were answered.
    Ok(if keys.gone() {
        Turn::Ended(Outcome::Signal(SIGHUP))
    } else {
        Turn::GoesOn
    })
}

/// What came of the keys the terminal said.
enum Turn {
    /// Nothing the loop has to see to.
    GoesOn,
    Ended(Outcome),
    /// A step is to run where the person sees it before the page is drawn again.
    Runs(Before),
    /// A key brought another mode, and the page is to be drawn for it first.
    Drawn,
}

/// The lines of the page the reader is looking at, cut to the body's height.
fn column<'t>(
    thread: &'t AnchoredThread,
    sheet: &Sheet,
    view: &View,
    height: u16,
) -> Vec<Line<'t>> {
    let top = view.top();
    let bottom = top + u32::from(height);
    let first = view
        .starts()
        .partition_point(|&start| start <= top)
        .saturating_sub(1);
    let mut lines = Vec::new();
    for (index, row) in view.rows().iter().enumerate().skip(first) {
        let start = view.start_of(index);
        if start >= bottom {
            break;
        }
        let shown = row_lines(view, sheet, thread, *row, index == view.cursor());
        let skip = top.saturating_sub(start) as usize;
        let room = (bottom - start.max(top)) as usize;
        lines.extend(shown.into_iter().skip(skip).take(room));
    }
    lines
}

/// What the program is doing, at the right of the status line: b4 at work; what was last said
/// of a key, whatever stands over the page; on the page with nothing over it, what b4 asks of
/// the series, and that comments which belong to no line are hidden.
fn state(app: &App) -> Vec<Span<'static>> {
    if let Some(busy) = app.busy() {
        return vec![busy.into()];
    }
    if let Some(remark) = &app.remark {
        return vec![remark.clone().yellow()];
    }
    if app.under() != Input::Page {
        return Vec::new();
    }
    if let Mode::Bench(bench) = &app.mode
        && let Some(said) = bench.current().and_then(|series| series.said.as_ref())
    {
        let wants = report::wants(said);
        if !wants.is_empty() {
            return vec![format!("b4 asks: {}", wants.join("; ")).yellow()];
        }
    }
    if let Phase::Showing { thread, view } = &app.phase {
        // Comments that belong to no line are invisible once hidden: say that they exist.
        let hidden = !view.shows_top_comments()
            && thread.comments.iter().any(|comment| {
                matches!(
                    comment.anchor.target(),
                    AnchorTarget::Series { .. } | AnchorTarget::Patch { .. }
                )
            });
        if hidden {
            return vec!["top comments hidden, t shows them".dim()];
        }
    }
    Vec::new()
}

fn draw(frame: &mut Frame, app: &mut App) {
    let state = state(app);
    // What the action bar says comes from the keys that answer now, as what answers them does.
    let said: Vec<(&str, bool)> = app
        .keys()
        .iter()
        .filter_map(|binding| binding.bar.map(|said| (said, binding.keeps())))
        .collect();
    let actions = render::actions(
        usize::from(frame.area().width),
        &said,
        Style::new().add_modifier(Modifier::DIM),
    );
    let [bar, body, status, beneath] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(u16::try_from(actions.len()).unwrap_or(u16::MAX)),
    ])
    .areas(frame.area());
    // What stands over the page leaves the action bar its lines: the keys of what stands
    // are said there, and never go with what scrolls.
    let over = Rect {
        height: frame.area().height.saturating_sub(beneath.height),
        ..frame.area()
    };
    let shown = match &app.mode {
        Mode::Bench(bench) => bench.current(),
        Mode::Open { .. } => None,
    };
    // A series with nothing to place has what is done before it is sent all the same: the
    // page says so, in the words the commands keep for that key.
    let before_sending = app
        .bindings()
        .into_iter()
        .find(|binding| binding.keys == "p")
        .map(|p| format!("{}  {}", p.keys, p.does));
    match &mut app.phase {
        Phase::Loading { note } => {
            frame.render_widget(top_of(shown, bar.width), bar);
            frame.render_widget(Paragraph::new(note.as_str()).centered(), body);
            frame.render_widget(
                render::bar(
                    status.width,
                    vec![" loreroll".dim()],
                    state,
                    render::Gives::Left,
                ),
                status,
            );
        }
        Phase::Idle { note } => {
            frame.render_widget(top_of(shown, bar.width), bar);
            let page = before_sending.map_or_else(|| note.clone(), |p| format!("{note}\n\n{p}"));
            frame.render_widget(
                Paragraph::new(render::block(&page, usize::from(body.width))).centered(),
                body,
            );
            frame.render_widget(
                render::bar(
                    status.width,
                    vec![" loreroll".dim()],
                    state,
                    render::Gives::Left,
                ),
                status,
            );
        }
        Phase::Showing { thread, view } => {
            view.layout(thread, body.width, body.height);
            frame.render_widget(render::overview(thread, &app.sheet, view, bar.width), bar);
            frame.render_widget(
                Paragraph::new(column(thread, &app.sheet, view, body.height)),
                body,
            );
            frame.render_widget(
                render::status(thread, &app.sheet, state, status.width),
                status,
            );
        }
    }
    frame.render_widget(Paragraph::new(actions), beneath);
    if let Some(offer) = &app.offer {
        draw_offer(frame, offer, over);
    }
    if let Some(panel) = &app.flight {
        flight::draw(frame, panel, app.under(), over);
    }
    if app.palette.is_some() {
        draw_commands(frame, app, over);
    }
}

/// The line above a page that shows no column: of the series shown its branch, the version it
/// works towards and its title; of a thread on its own, nothing.
fn top_of(series: Option<&Series>, width: u16) -> Line<'_> {
    match series {
        Some(series) => render::heading(
            &series.branch,
            series.cover.tracking.series.revision,
            series.subject(),
            width,
        ),
        None => Line::from(" "),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests;
