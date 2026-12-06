//! The terminal interface. A session leaves the terminal as it found it, however it ends: on
//! a key, on a signal, or on a panic.

pub mod render;
mod view;

use std::cell::Cell;
use std::io;
use std::panic;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use loreroll_core::Error;
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, Stage, load};
use loreroll_core::model::{AnchorTarget, AnchoredThread, ThreadOrigin};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Stylize;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::{Frame, Terminal};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::Failure;
use render::row_lines;
use view::View;

/// How long a look for a key waits while a worker has news to bring.
const POLL: Duration = Duration::from_millis(50);
/// The same once nothing is waited for.
const IDLE_POLL: Duration = Duration::from_millis(500);

thread_local! {
    /// Whether this is the thread the terminal was taken on. Only that one gives it back.
    static ON_STAGE: Cell<bool> = const { Cell::new(false) };
}

/// The keys the column answers to.
const KEYS: &[(&str, &str)] = &[
    ("j k", "line down, up"),
    ("PgDn PgUp", "page down, up"),
    ("g G", "top, bottom"),
    ("n N", "next comment, previous comment"),
    ("c C", "fold the comment under the mark, or all of them"),
    ("t", "comments that belong to no line: show, hide"),
    ("Tab", "next patch"),
    ("[ ]", "previous, next series version"),
    ("w", "wrap long lines, or cut them"),
    (
        "r",
        "ask the archive about the thread again, when it came from there",
    ),
    ("?", "these keys"),
    ("q", "quit"),
];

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
    let previous = Arc::new(panic::take_hook());
    let report = Arc::clone(&previous);
    panic::set_hook(Box::new(move |info| {
        // A worker's panic is caught and said on the page, and the interface goes on: the
        // terminal is given back only by the thread that took it.
        if ON_STAGE.with(|on_stage| on_stage.get()) {
            restore();
        }
        report(info);
    }));
    ON_STAGE.with(|on_stage| on_stage.set(true));
    let outcome = session(&client, source, cache, revalidate);
    ON_STAGE.with(|on_stage| on_stage.set(false));
    panic::set_hook(Box::new(move |info| previous(info)));
    outcome
}

fn session(
    client: &Arc<LoreClient>,
    source: ThreadOrigin,
    cache: Arc<Option<Cache>>,
    revalidate: Revalidate,
) -> Result<Outcome, Failure> {
    // The signals are caught before the terminal is taken: one that lands in between would
    // end the program with the terminal still taken.
    let mut signals = Signals::new([SIGINT, SIGQUIT, SIGTERM, SIGHUP])?;
    enable_raw_mode()?;
    let _raw = RawMode;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    let (tx, rx) = mpsc::channel();
    let signaled = tx.clone();
    thread::spawn(move || {
        for signal in signals.forever() {
            if signaled.send(Message::Signal(signal)).is_err() {
                break;
            }
        }
    });
    start(&tx, client, &source, &cache, revalidate);
    let mut app = App {
        phase: Phase::Loading {
            note: String::from("loading the thread…"),
        },
        busy: None,
        notice: None,
        from_archive: matches!(source, ThreadOrigin::Lore(_)),
        help: false,
    };
    loop {
        let waiting = app.is_waiting();
        terminal.draw(|frame| draw(frame, &mut app))?;
        if event::poll(if waiting { POLL } else { IDLE_POLL })? {
            let event = event::read()?;
            // What is not a key, a resize or a mouse movement, changes nothing here, and
            // the worker's news is still looked for after it.
            if let Event::Key(key) = event
                && key.kind != KeyEventKind::Release
            {
                match on_key(&mut app, key) {
                    Action::None => {}
                    Action::Refresh => {
                        app.busy = Some(String::from("checking the archive…"));
                        start(&tx, client, &source, &cache, Revalidate::Always);
                    }
                    Action::Quit => return Ok(Outcome::Quit),
                }
            }
        }
        if let Some(outcome) = inbox(&rx, &mut app)? {
            return Ok(outcome);
        }
    }
}

/// Stands for the terminal state a session enters, and leaves it when dropped.
struct RawMode;

impl Drop for RawMode {
    fn drop(&mut self) {
        restore();
    }
}

/// Leaves raw mode and the alternate screen. Calling it again changes nothing.
fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen);
}

/// What the threads around the interface report.
enum Message {
    Stage(Stage),
    Loaded(Box<Result<(AnchoredThread, LoadInfo), Error>>),
    Signal(i32),
}

/// Brings the thread in on another thread. Every stage, then the outcome, arrive on `tx`.
fn start(
    tx: &Sender<Message>,
    client: &Arc<LoreClient>,
    source: &ThreadOrigin,
    cache: &Arc<Option<Cache>>,
    revalidate: Revalidate,
) {
    let tx = tx.clone();
    let client = Arc::clone(client);
    let source = source.clone();
    let cache = Arc::clone(cache);
    thread::spawn(move || {
        // A panic in here must end the interface, not leave it waiting for news that never
        // comes.
        let loaded = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            load(
                &client,
                &source,
                cache.as_ref().as_ref(),
                revalidate,
                &mut |stage| {
                    let _ = tx.send(Message::Stage(stage));
                },
            )
        }));
        let result = loaded.unwrap_or_else(|panic| {
            Err(Error::Io {
                context: String::from("loading the thread"),
                source: io::Error::other(panicked(panic.as_ref())),
            })
        });
        let _ = tx.send(Message::Loaded(Box::new(result)));
    });
}

/// The text of a panic's payload.
fn panicked(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        String::from("it panicked")
    }
}

/// Hands the worker's news to the page. `Some` ends the session.
fn inbox(rx: &Receiver<Message>, app: &mut App) -> Result<Option<Outcome>, Failure> {
    loop {
        match rx.try_recv() {
            Ok(Message::Stage(stage)) => {
                let note = said(stage);
                if let Phase::Loading { note: at } = &mut app.phase {
                    *at = note.clone();
                }
                if app.busy.is_some() {
                    app.busy = Some(note);
                }
            }
            Ok(Message::Loaded(result)) => {
                app.busy = None;
                match *result {
                    Ok((thread, info)) => app.show(thread, info),
                    Err(error) => {
                        if let Phase::Loading { .. } = app.phase {
                            return Err(error.into());
                        }
                        app.notice = Some(error.to_string());
                    }
                }
            }
            Ok(Message::Signal(signal)) => return Ok(Some(Outcome::Signal(signal))),
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => {
                return Err(io::Error::other("the thread was never brought in").into());
            }
        }
    }
}

/// How a stage reads on the status line.
fn said(stage: Stage) -> String {
    match stage {
        Stage::Fetching { revalidating } => {
            if revalidating {
                "checking the archive…"
            } else {
                "fetching from the archive…"
            }
        }
        Stage::UpToDate => "",
        Stage::Decoding => "decoding…",
        Stage::Placing => "placing the replies…",
    }
    .to_string()
}

/// What stands between the two bars.
enum Phase {
    Loading { note: String },
    Showing { thread: AnchoredThread, view: View },
}

struct App {
    phase: Phase,
    /// How far the archive is through being asked about a thread already shown.
    busy: Option<String>,
    /// Why the thread shown is not the archive's latest word, when it is not.
    notice: Option<String>,
    /// Whether the archive can be asked about the thread again.
    from_archive: bool,
    help: bool,
}

impl App {
    /// Whether a worker is still to report, and so a key is looked for often.
    fn is_waiting(&self) -> bool {
        self.busy.is_some() || matches!(self.phase, Phase::Loading { .. })
    }

    fn show(&mut self, thread: AnchoredThread, info: LoadInfo) {
        self.notice = info.error;
        match &mut self.phase {
            Phase::Loading { .. } => {
                let view = View::new(&thread);
                self.phase = Phase::Showing { thread, view };
            }
            Phase::Showing {
                thread: before,
                view,
            } => {
                view.rebind(before, &thread);
                *before = thread;
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    None,
    Refresh,
    Quit,
}

/// What a key does to the page.
fn on_key(app: &mut App, key: KeyEvent) -> Action {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        return Action::Quit;
    }
    let pressed = key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT;
    if !pressed {
        return Action::None;
    }
    if key.code == KeyCode::Char('q') || key.code == KeyCode::Esc {
        return Action::Quit;
    }
    if app.help || key.code == KeyCode::Char('?') {
        app.help = !app.help;
        return Action::None;
    }
    let Phase::Showing { thread, view } = &mut app.phase else {
        return Action::None;
    };
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => view.move_by(1),
        KeyCode::Char('k') | KeyCode::Up => view.move_by(-1),
        KeyCode::Char('J') | KeyCode::Char(' ') | KeyCode::PageDown => view.page(true),
        KeyCode::Char('K') | KeyCode::PageUp => view.page(false),
        KeyCode::Char('g') | KeyCode::Home => view.jump(false),
        KeyCode::Char('G') | KeyCode::End => view.jump(true),
        KeyCode::Char('n') => view.next_comment(),
        KeyCode::Char('N') => view.previous_comment(),
        KeyCode::Tab => view.show_patch(thread, true),
        KeyCode::BackTab => view.show_patch(thread, false),
        KeyCode::Char(']') => view.show_series(thread, true),
        KeyCode::Char('[') => view.show_series(thread, false),
        KeyCode::Char('c') => view.toggle_card(thread),
        KeyCode::Char('C') => {
            let open = view
                .rows()
                .iter()
                .filter_map(|row| row.comment())
                .any(|comment| !view.is_folded(comment));
            view.fold_cards(thread, open);
        }
        KeyCode::Char('t') => view.toggle_top_comments(thread),
        KeyCode::Char('w') => view.toggle_wrap(thread),
        KeyCode::Char('r') if app.busy.is_none() && app.from_archive => return Action::Refresh,
        _ => {}
    }
    Action::None
}

/// The lines of the page the reader is looking at, cut to the body's height.
fn column<'t>(thread: &'t AnchoredThread, view: &View, height: u16) -> Vec<Line<'t>> {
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
        let shown = row_lines(view, thread, *row, index == view.cursor());
        let skip = top.saturating_sub(start) as usize;
        let room = (bottom - start.max(top)) as usize;
        lines.extend(shown.into_iter().skip(skip).take(room));
    }
    lines
}

/// What the program is doing, at the right of the status line.
fn state(app: &App) -> Vec<Span<'static>> {
    if let Some(busy) = &app.busy {
        return vec![busy.clone().into()];
    }
    if let Some(notice) = &app.notice {
        return vec![format!("cached copy: {notice}").yellow()];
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
    vec!["? for keys".dim()]
}

fn draw(frame: &mut Frame, app: &mut App) {
    let state = state(app);
    let [bar, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    match &mut app.phase {
        Phase::Loading { note } => {
            frame.render_widget(Paragraph::new(note.as_str()).centered(), body);
            frame.render_widget(Paragraph::new(format!(" loreroll · {note}")), status);
        }
        Phase::Showing { thread, view } => {
            view.layout(thread, body.width, body.height);
            frame.render_widget(render::overview(thread, view, bar.width), bar);
            frame.render_widget(Paragraph::new(column(thread, view, body.height)), body);
            frame.render_widget(render::status(thread, state, status.width), status);
        }
    }
    if app.help {
        let keys: Vec<Line> = keys(app.from_archive)
            .map(|(keys, does)| Line::from(vec![format!("{keys:>12}  ").bold(), (*does).into()]))
            .collect();
        let area = centered(frame.area(), 72, keys.len() as u16 + 2);
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(keys).block(Block::bordered().title(" keys ")),
            area,
        );
    }
}

/// The keys as they are listed in the help: asking the archive about the thread is one of
/// them only when the thread came from the archive.
fn keys(from_archive: bool) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    KEYS.iter()
        .filter(move |(key, _)| from_archive || *key != "r")
}

/// A box of the given size in the middle of `around`.
fn centered(around: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(around.width);
    let height = height.min(around.height);
    Rect {
        x: around.x + (around.width - width) / 2,
        y: around.y + (around.height - height) / 2,
        width,
        height,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::tui::view::Row;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn pressed(code: KeyCode) -> KeyEvent {
        key(code, KeyModifiers::NONE)
    }

    /// The interface with the fixture's thread shown.
    fn showing() -> App {
        let thread = fixture::thread();
        let view = View::new(&thread);
        App {
            phase: Phase::Showing { thread, view },
            busy: None,
            notice: None,
            from_archive: true,
            help: false,
        }
    }

    fn selected(app: &App) -> Row {
        let Phase::Showing { view, .. } = &app.phase else {
            panic!("a thread is shown");
        };
        view.rows()[view.cursor()]
    }

    #[test]
    fn the_keys_walk_the_column() {
        let mut app = showing();
        assert_eq!(on_key(&mut app, pressed(KeyCode::Tab)), Action::None);
        assert_eq!(selected(&app), Row::Top(3), "Tab moves to the next patch");
        assert_eq!(on_key(&mut app, pressed(KeyCode::Tab)), Action::None);
        assert_eq!(selected(&app), Row::Top(4), "and round again to the first");
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('n'))), Action::None);
        assert_eq!(selected(&app), Row::Card(0));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('N'))), Action::None);
        assert_eq!(selected(&app), Row::Top(4));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('t'))), Action::None);
        let Phase::Showing { view, .. } = &app.phase else {
            panic!("a thread is shown");
        };
        assert!(!view.shows_top_comments());
    }

    #[test]
    fn a_card_folds_and_the_help_comes_and_goes() {
        let mut app = showing();
        on_key(&mut app, pressed(KeyCode::Char('n')));
        on_key(&mut app, pressed(KeyCode::Char('c')));
        assert!(app.shows_folded(0), "c closes the card under the mark");
        on_key(&mut app, pressed(KeyCode::Char('C')));
        assert!(
            [0, 1, 2, 4]
                .iter()
                .all(|comment| app.shows_folded(*comment)),
            "C closes every card in the column while one is open"
        );
        on_key(&mut app, pressed(KeyCode::Char('C')));
        assert!(
            [0, 1, 2, 4]
                .iter()
                .all(|comment| !app.shows_folded(*comment)),
            "and opens every card while all are closed"
        );
        on_key(&mut app, key(KeyCode::Char('?'), KeyModifiers::SHIFT));
        assert!(app.help);
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('j'))), Action::None);
        assert!(!app.help, "the next key only closes the help");
    }

    #[test]
    fn quitting_needs_no_thread_and_refresh_needs_an_idle_one() {
        let mut loading = App {
            phase: Phase::Loading {
                note: String::from("fetching from the archive…"),
            },
            busy: None,
            notice: None,
            from_archive: true,
            help: false,
        };
        assert_eq!(
            on_key(&mut loading, pressed(KeyCode::Char('r'))),
            Action::None,
            "nothing can be refreshed while the first copy is still coming"
        );
        assert_eq!(on_key(&mut loading, pressed(KeyCode::Tab)), Action::None);
        assert_eq!(
            on_key(&mut loading, pressed(KeyCode::Char('q'))),
            Action::Quit
        );

        let mut app = showing();
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('r'))),
            Action::Refresh
        );
        app.busy = Some(String::from("checking the archive…"));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
        assert_eq!(
            on_key(&mut app, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::Quit);
    }

    #[test]
    fn a_thread_that_came_from_a_file_is_not_asked_of_the_archive() {
        let mut app = showing();
        app.from_archive = false;
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('r'))),
            Action::None,
            "there is nothing behind the thread to ask"
        );
        assert_eq!(keys(false).count() + 1, KEYS.len());
        assert_eq!(keys(true).count(), KEYS.len());
    }

    #[test]
    fn a_key_with_alt_or_ctrl_does_nothing() {
        let mut app = showing();
        let before = selected(&app);
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            on_key(&mut app, key(KeyCode::Char('j'), modifiers));
            on_key(&mut app, key(KeyCode::Tab, modifiers));
            on_key(&mut app, key(KeyCode::Char('q'), modifiers));
        }
        assert_eq!(selected(&app), before);
    }

    #[test]
    fn the_inbox_shows_a_thread_keeps_an_older_one_and_ends_on_a_signal() {
        let (tx, rx) = mpsc::channel();
        let mut app = App {
            phase: Phase::Loading {
                note: String::new(),
            },
            busy: None,
            notice: None,
            from_archive: true,
            help: false,
        };
        tx.send(Message::Stage(Stage::Decoding))
            .expect("the stage arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            app.phase_note(),
            "decoding…",
            "a stage is read while the thread is coming"
        );

        tx.send(Message::Loaded(Box::new(Err(Error::EmptyThread))))
            .expect("the outcome arrives");
        assert!(
            matches!(inbox(&rx, &mut app), Err(Failure::Core(Error::EmptyThread))),
            "a thread that never comes is the end"
        );

        let mut app = showing();
        app.busy = Some(String::from("checking the archive…"));
        tx.send(Message::Loaded(Box::new(Ok((
            fixture::thread(),
            LoadInfo::default(),
        )))))
        .expect("the outcome arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(app.busy.is_none() && app.notice.is_none());

        tx.send(Message::Signal(SIGTERM))
            .expect("the signal arrives");
        assert!(matches!(
            inbox(&rx, &mut app),
            Ok(Some(Outcome::Signal(SIGTERM)))
        ));
    }

    impl App {
        fn shows_folded(&self, comment: usize) -> bool {
            let Phase::Showing { view, .. } = &self.phase else {
                panic!("a thread is shown");
            };
            view.is_folded(comment)
        }

        fn phase_note(&self) -> &str {
            let Phase::Loading { note } = &self.phase else {
                panic!("the thread is still coming");
            };
            note
        }
    }
}
