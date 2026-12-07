//! The terminal interface. A session leaves the terminal as it found it, however it ends: on
//! a key, on a signal, or on a panic. When the terminal goes, the session ends with it.

mod bench;
mod flight;
pub mod render;
mod view;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::panic;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use loreroll_core::Error;
use loreroll_core::action;
use loreroll_core::b4::{Collected, Refusal};
use loreroll_core::checks::{Checks, Finding};
use loreroll_core::cover;
use loreroll_core::editor;
use loreroll_core::git::Git;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, Stage, load};
use loreroll_core::model::{
    ActionPlan, ActionStep, AnchorTarget, AnchoredThread, LoreLocator, ThreadOrigin,
};
use loreroll_core::preflight::{self, Fix};
use loreroll_core::review::{self, Mailbox, Sources};
use loreroll_core::send::{self, Sign, Standing, Whom};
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
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGWINCH};
use signal_hook::flag;
use signal_hook::iterator::Signals;

use crate::{Failure, report};
use bench::{Bench, Page, Read};
use flight::{Flight, Tab, Whole, Written};
use render::{Sheet, row_lines};
use view::View;

/// Whether a step is running before the person — an editor, or b4 asking before anything
/// leaves. A break typed then is the step's: it was typed to the step, and it ends nothing
/// here.
static WITH_THE_PERSON: AtomicBool = AtomicBool::new(false);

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
    ("w", "wrap long lines, or cut them"),
    ("?", "these keys"),
    ("q", "quit"),
];

/// What a thread opened on its own answers to beyond those, when the archive holds it.
const OPEN_KEYS: &[(&str, &str)] = &[(
    "r",
    "ask the archive about the thread again, when it came from there",
)];

/// What the workbench answers to beyond those.
const BENCH_KEYS: &[(&str, &str)] = &[
    ("x", "tick the comment under the mark, or untick it"),
    ("[ ]", "previous, next version sent"),
    ("h l", "previous, next series"),
    ("r", "ask b4 and the archive about every series again"),
    (
        "p",
        "before the series is sent: the checker's findings, whom the cover letter goes to, what would go out",
    ),
    (
        "T",
        "trailers the review collected: ask b4 which, and add them",
    ),
];

/// What the panel over the page answers to: to these alone while it stands.
const FLIGHT_KEYS: &[(&str, &str)] = &[
    ("Tab", "findings, the cover letter, what would go out"),
    ("j k", "the next finding, recipient or message"),
    ("J K", "scroll"),
    ("Enter", "fix the finding, write the letter, show a message"),
    ("Space", "keep the recipient under the mark, or drop them"),
    ("r", "ask b4 again for what the tab shows"),
    ("c", "collect whom the patches name; copy the command"),
    ("e", "open the cover letter in the editor"),
    ("s", "send: asked first, to you alone under the mark"),
    ("S", "sign as configured, or not at all"),
    ("y", "yes; a second yes sends what is asked about"),
    ("q Esc", "close the panel; asked whether to send: nothing"),
];

/// What is said when b4 is asked of while it is asked something else.
const BUSY: &str = "b4 is being asked something else: wait for its answer";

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

/// Takes the terminal for as long as `show` runs, and sees it given back however that ends.
fn showing(
    client: Arc<LoreClient>,
    cache: Arc<Option<Cache>>,
    show: impl FnOnce(Arc<LoreClient>, Arc<Option<Cache>>) -> Result<Outcome, Failure>,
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
    let outcome = show(client, cache);
    ON_STAGE.with(|on_stage| on_stage.set(false));
    panic::set_hook(Box::new(move |info| previous(info)));
    outcome
}

/// What the page is about.
enum Mode {
    /// A thread, brought in from `source`.
    Open { source: ThreadOrigin },
    /// The series of a repository, as the workbench holds them.
    Bench(Box<Bench>),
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

/// Answers what crossterm reads of the terminal until nothing is left: one read holds many
/// keys, a paste. What comes back is what the keys came to: nothing the loop has to see to,
/// the session ending — on a key, or on the terminal going —, or a step to run before the
/// person first.
fn answered(app: &mut App, keys: &Keys) -> Result<Turn, Failure> {
    // The terminal is looked at once more before crossterm is asked each time: it may go
    // between the waiting and the asking, and crossterm would go round on it without end.
    // What is left of that is the moment between the looking and crossterm's reading.
    while !keys.gone() && event::poll(Duration::ZERO)? {
        let event = event::read()?;
        // What is not a key, a resize or a mouse movement, changes nothing here, and the
        // worker's news is still looked for after it.
        if let Event::Key(key) = event
            && key.kind != KeyEventKind::Release
        {
            match on_key(app, key) {
                Action::None => {}
                Action::Quit => return Ok(Turn::Ended(Outcome::Quit)),
                Action::Before(before) => return Ok(Turn::Runs(before)),
            }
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
}

/// Runs the step where the person sees it — an editor, or b4 asking before anything leaves —
/// and goes on with what follows it before the page is shown again: the terminal is the
/// person's for as long as the step runs, and what follows it must not be cut short by a
/// signal that landed meanwhile, which is read only once the page is back.
fn before_the_person(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    keys: &Keys,
    app: &mut App,
    before: Before,
) -> Result<(), Failure> {
    restore();
    WITH_THE_PERSON.store(true, Ordering::Relaxed);
    // The step reads what the person answers where the keys come from: the terminal, and not
    // the program's own standard input, which a shell may have sent elsewhere.
    let stdin = match &keys.tty {
        Some(tty) => Stdio::from(tty.try_clone()?),
        None => Stdio::inherit(),
    };
    let answer = if before.sends {
        action::send(&before.step, &before.env, stdin)
    } else {
        action::in_person(&before.step, &before.env, stdin)
    };
    WITH_THE_PERSON.store(false, Ordering::Relaxed);
    app.came_back(before, answer);
    // On a terminal that went meanwhile the page is not taken back: the loop ends the
    // session as on a hang-up.
    if keys.gone() {
        return Ok(());
    }
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    // The screen was the step's: what the page had on it is gone, and is drawn whole. The page
    // is the whole screen, so nothing is kept of where the step left the cursor.
    let size = terminal.size()?;
    terminal.resize(Rect::new(0, 0, size.width, size.height))?;
    Ok(())
}

/// What the terminal came to while it was waited on.
enum Came {
    /// It has something to say.
    Said,
    /// It went away: whoever showed it closed it, without a word said to the program.
    Gone,
    Nothing,
}

/// The terminal the keys come from, as crossterm reads them: the standard input when it is
/// a terminal, else `/dev/tty`. It is waited on in place of crossterm, which is asked only
/// once the terminal has something to say: crossterm 0.29 goes round without end on a
/// terminal that went (`UnixInternalEventSource::try_read` asks a read that answers nothing,
/// again and again), and no signal says of a terminal that is the controlling terminal of no
/// session.
struct Keys {
    /// `/dev/tty`, when the standard input is no terminal.
    tty: Option<File>,
    /// Whether the window changed its size since the page was last drawn for it.
    resized: Arc<AtomicBool>,
}

impl Keys {
    fn of_stdin() -> io::Result<Self> {
        // The window changing its size is a flag, and not one of the signals read as messages:
        // a message is taken by whoever reads it first, and the waiting for the keys is to
        // see every one of them.
        let resized = Arc::new(AtomicBool::new(false));
        flag::register(SIGWINCH, Arc::clone(&resized))?;
        let tty = if io::stdin().is_terminal() {
            None
        } else {
            Some(OpenOptions::new().read(true).write(true).open("/dev/tty")?)
        };
        Ok(Self { tty, resized })
    }

    /// Waits for the terminal for at most `wait`.
    fn came(&self, wait: Duration) -> Came {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};

        // The window changed its size since the last turn: the page is drawn for it now. The
        // signal wakes a waiting it lands in, and is kept for one it lands out of.
        if self.resized.swap(false, Ordering::Relaxed) {
            return Came::Nothing;
        }
        let gone = PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL;
        let stdin = io::stdin();
        let mut terminal = [match &self.tty {
            Some(tty) => PollFd::new(tty, gone | PollFlags::IN),
            None => PollFd::new(&stdin, gone | PollFlags::IN),
        }];
        let Ok(until) = Timespec::try_from(wait) else {
            return Came::Nothing;
        };
        if let Err(error) = poll(&mut terminal, Some(&until)) {
            // Interrupted, the terminal is asked again on the next turn. Anything else
            // would come back at once for as long as asked: the turn is waited out instead.
            if error.kind() != io::ErrorKind::Interrupted {
                thread::sleep(wait);
            }
            return Came::Nothing;
        }
        let came = terminal[0].revents();
        if came.intersects(gone) {
            Came::Gone
        } else if came.contains(PollFlags::IN) {
            Came::Said
        } else {
            Came::Nothing
        }
    }

    /// Whether the terminal went away.
    fn gone(&self) -> bool {
        matches!(self.came(Duration::ZERO), Came::Gone)
    }
}

/// What the worker and the thread that ends the session share about the trailers: the room
/// the mailbox for b4 is written in is made before b4 is asked, and is taken away when the
/// offer is over or the session ends, whatever became of asking.
#[derive(Default)]
struct Posted {
    /// The room of the offer, until it is over.
    room: Option<Arc<Mailbox>>,
}

impl Posted {
    /// Keeps the room an offer is made in, taking the room of the offer before back.
    fn hold(&mut self, room: Arc<Mailbox>) {
        self.take_back();
        self.room = Some(room);
    }

    /// Takes the room away. A b4 still reading the mail goes on reading what it has open.
    fn take_back(&mut self) {
        if let Some(room) = self.room.take() {
            room.remove();
        }
    }
}

/// Takes the room away when the session leaves, however it leaves.
struct Leaving(Arc<Mutex<Posted>>);

impl Drop for Leaving {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_back();
    }
}

/// Why b4 rewrote nothing, as the worker last said of it: `None` when it did.
fn unadded(rx: &Receiver<Message>) -> Option<String> {
    let mut why = None;
    while let Ok(message) = rx.try_recv() {
        // What else was said on the way, by the worker or by a signal, is nothing to this.
        match message {
            Message::Trailers(asked) => why = asked.result.as_ref().err().cloned(),
            Message::Carried(carried) => why = carried.result.as_ref().err().cloned(),
            _ => {}
        }
    }
    why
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

/// What the worker reports.
enum Message {
    Stage(Stage),
    Loaded(Box<Result<(AnchoredThread, LoadInfo), Error>>),
    Surveyed(Box<Result<(local::Workspace, Vec<Read>), Error>>),
    Read(Box<Read>),
    Trailers(Box<Asked>),
    Checked(Box<Checked>),
    Carried(Box<Carried>),
    Wrote(Box<Wrote>),
    Signal(i32),
}

/// What b4 came to about the trailers of a series' review, as the worker brings it in.
#[derive(Debug)]
struct Asked {
    branch: String,
    version: u32,
    /// What came of it, or why b4 was not asked.
    result: Result<Collected, String>,
}

/// What b4 came to about the patches of a series before it is sent, as the worker brings it
/// in.
struct Checked {
    branch: String,
    /// What the checker said of them, or why b4 could not check.
    result: Result<Checks, String>,
}

/// What b4 did with the cover letter of a series, as the worker brings it in.
struct Carried {
    branch: String,
    did: Letter,
    /// What b4 said, or why it did nothing.
    result: Result<String, String>,
}

/// What b4 wrote instead of sending, as the worker brings it in.
struct Wrote {
    branch: String,
    /// Where the series stood while b4 was asked, with the messages, or why b4 wrote none:
    /// what was written out stands for that one alone.
    answer: Result<(Standing, Written), String>,
}

/// What b4 is asked to do with the cover letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Letter {
    /// Collect into it whom the patches name.
    Collect,
    /// Take it as marked.
    Write,
}

/// What the worker is asked to do. It does one at a time, in the order given.
#[derive(Debug, PartialEq, Eq)]
enum Job {
    /// Bring the thread in.
    Open {
        source: ThreadOrigin,
        revalidate: Revalidate,
    },
    /// Read the series of the repository around `dir`, with what b4 says of each and the
    /// review of what each sent last.
    Survey {
        dir: PathBuf,
        revalidate: Revalidate,
    },
    /// Read the review of `version` of the series in the repository around `dir`.
    Review {
        dir: PathBuf,
        series: Box<Series>,
        version: u32,
        revalidate: Revalidate,
    },
    /// Ask `b4` which trailers the review of `version` of the series collected, from the
    /// thread the cache holds at `where_at`, written into `room`; with `apply`, have it add
    /// them from what it read.
    Trailers {
        dir: PathBuf,
        series: Box<Series>,
        version: u32,
        where_at: LoreLocator,
        room: Arc<Mailbox>,
        apply: bool,
    },
    /// Have b4 check the patches of the series, in the work tree its branch is checked out
    /// in.
    Check { dir: PathBuf, series: Box<Series> },
    /// Have b4 do `did` to the cover letter of the series. With `kept` — by the place of each
    /// in what the letter names — it is taken as marked.
    Cover {
        dir: PathBuf,
        series: Box<Series>,
        did: Letter,
        kept: Vec<bool>,
    },
    /// Have b4 write the messages of the series out as they would go out, signing them as
    /// `sign` says. Nothing is sent.
    WriteOut {
        dir: PathBuf,
        series: Box<Series>,
        sign: Sign,
    },
}

impl Job {
    /// What it is, as the status line says of it while it is out.
    fn what(&self) -> &'static str {
        match self {
            Self::Open {
                revalidate: Revalidate::Always,
                ..
            } => "checking the archive",
            Self::Open { .. } => "loading the thread",
            Self::Survey { .. } => "asking b4 and the archive about the series",
            Self::Review { .. } => "reading the review of a version",
            Self::Trailers { apply: false, .. } => "asking b4 about the trailers",
            Self::Trailers { .. } => "adding the trailers",
            Self::Check { .. } => "checking the patches with b4",
            Self::Cover {
                did: Letter::Collect,
                ..
            } => "having b4 collect whom the series goes to",
            Self::Cover { .. } => "writing the cover letter as marked",
            Self::WriteOut { .. } => "having b4 write the messages out",
        }
    }

    /// Whether the session waits for it at its end. b4 rewrites the commits of the branch, or
    /// writes into a room of the job's: ended with the session, the one would leave the
    /// branch between two states, and the other the room behind.
    fn whole(&self) -> bool {
        matches!(
            self,
            Self::Trailers { apply: true, .. } | Self::Cover { .. } | Self::WriteOut { .. }
        )
    }

    /// Does it on the worker's thread. Whatever comes of it, a panic included, is one message:
    /// the interface must not be left waiting for news that never comes.
    fn run(self, tx: &Sender<Message>, client: &LoreClient, cache: Option<&Cache>) {
        let said = tx.clone();
        let mut report = move |stage| {
            let _ = said.send(Message::Stage(stage));
        };
        let message = match self {
            Job::Open { source, revalidate } => {
                Message::Loaded(Box::new(caught("the thread", || {
                    load(client, &source, cache, revalidate, &mut report)
                })))
            }
            Job::Survey { dir, revalidate } => {
                Message::Surveyed(Box::new(caught("the series", || {
                    survey(&dir, client, cache, revalidate, &mut report)
                })))
            }
            Job::Review {
                dir,
                series,
                version,
                revalidate,
            } => Message::Read(Box::new(Read {
                branch: series.branch.clone(),
                tip: series.tip.clone(),
                version,
                result: caught("the review", || {
                    Git::at(&dir).and_then(|git| {
                        read(
                            &git,
                            &series,
                            version,
                            client,
                            cache,
                            revalidate,
                            &mut report,
                        )
                    })
                })
                .map_err(|error| error.to_string()),
            })),
            Job::Trailers {
                dir,
                series,
                version,
                where_at,
                room,
                apply,
            } => Message::Trailers(Box::new(Asked {
                branch: series.branch.clone(),
                version,
                result: caught("the trailers", || {
                    Git::at(&dir)
                        .and_then(|git| trailers(&git, &series, &where_at, cache, &room, apply))
                })
                .map_err(|error| error.to_string()),
            })),
            Job::Check { dir, series } => Message::Checked(Box::new(Checked {
                branch: series.branch.clone(),
                result: tried("the check", || {
                    preflight::check(&Git::at(&dir).map_err(in_words)?, &series)
                }),
            })),
            Job::Cover {
                dir,
                series,
                did,
                kept,
            } => Message::Carried(Box::new(Carried {
                branch: series.branch.clone(),
                did,
                result: tried("the cover letter", || {
                    let git = Git::at(&dir).map_err(in_words)?;
                    // Kept until b4 has taken it: the draft goes with the work that wrote it.
                    let draft = match did {
                        Letter::Write => {
                            Some(cover::draft(&git, &series, &kept).map_err(in_words)?)
                        }
                        Letter::Collect => None,
                    };
                    let plan = match &draft {
                        Some(draft) => draft.write(&series)?,
                        None => cover::collect(&series)?,
                    };
                    let said = crate::ran(&plan, git.environment()).map_err(in_words)?;
                    match &draft {
                        // b4 stores what its editor hands back: what it says of that is checked
                        // against the branch.
                        Some(draft) if !draft.taken(&git, &series)? => Err(Refusal::Other(
                            format!("b4 left the letter as it was. b4 said:\n{said}"),
                        )),
                        _ => Ok(said),
                    }
                }),
            })),
            Job::WriteOut { dir, series, sign } => Message::Wrote(Box::new(Wrote {
                branch: series.branch.clone(),
                // The series as the repository holds it while b4 is asked, whatever the page
                // was told of it last: the messages stand for that one, as on the command line.
                answer: tried("what would go out", || {
                    let git = Git::at(&dir).map_err(in_words)?;
                    let before = send::Standing::of(&git, &series)?;
                    let preview = send::preview(&git, &series, sign)?;
                    let mut messages = Vec::with_capacity(preview.messages().len());
                    for (at, of) in preview.messages().iter().enumerate() {
                        messages.push(Whole {
                            of: of.clone(),
                            text: preview.text(at).map_err(in_words)?.unwrap_or_default(),
                        });
                    }
                    let stood =
                        send::stood_while_writing(before, send::Standing::of(&git, &series))?;
                    Ok::<_, Refusal>((stood, Written { messages }))
                }),
            })),
        };
        let _ = tx.send(message);
    }
}

/// Runs `work`, and takes a panic in it as a failure that says so.
fn caught<T>(context: &str, work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    match panic::catch_unwind(panic::AssertUnwindSafe(work)) {
        Ok(done) => done,
        Err(panic) => Err(Error::Io {
            context: String::from(context),
            source: io::Error::other(panicked(panic.as_ref())),
        }),
    }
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

/// Runs `work`, and takes a panic in it as a failure that says so: whatever comes back is
/// in words, for the page to say.
fn tried<T, E: fmt::Display>(
    context: &str,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, String> {
    match panic::catch_unwind(panic::AssertUnwindSafe(work)) {
        Ok(done) => done.map_err(|refused| refused.to_string()),
        Err(panic) => Err(format!("{context}: {}", panicked(panic.as_ref()))),
    }
}

/// Why b4 did nothing, in the words of whatever knew.
fn in_words(error: impl fmt::Display) -> Refusal {
    Refusal::Other(error.to_string())
}

/// The series of the repository around `dir`, with what b4 says of each and what the review
/// of the version it sent last came to.
fn survey(
    dir: &Path,
    client: &LoreClient,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<(local::Workspace, Vec<Read>), Error> {
    let git = Git::at(dir)?;
    let mut workspace = local::find(&git)?;
    for series in &mut workspace.series {
        // What only b4 knows is asked of b4. A refusal stays with the series: the rest is
        // read all the same.
        let _ = local::ask(&git, series);
    }
    let reads = workspace
        .series
        .iter()
        .filter_map(|series| {
            let version = series.last_sent()?;
            Some(Read {
                branch: series.branch.clone(),
                tip: series.tip.clone(),
                version,
                result: read(&git, series, version, client, cache, revalidate, report)
                    .map_err(|error| error.to_string()),
            })
        })
        .collect();
    Ok((workspace, reads))
}

/// The review of `version` of the series, read from the archive and placed on the branch.
#[allow(clippy::too_many_arguments)]
fn read(
    git: &Git,
    series: &Series,
    version: u32,
    client: &LoreClient,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<review::Review, Error> {
    let where_at = series.thread_of(version)?;
    review::review(
        series,
        version,
        &where_at,
        &Sources {
            git,
            client,
            cache,
            store: cache.map(Cache::store),
            revalidate,
        },
        report,
    )
}

/// Asks `b4` about the trailers the review of the thread at `where_at` collected, and has it
/// add them when `apply` is set. b4 reads the thread from the mailbox in `room`, which the
/// thread that gives the job made: with `apply` that is the one the offer was made from.
fn trailers(
    git: &Git,
    series: &Series,
    where_at: &LoreLocator,
    cache: Option<&Cache>,
    room: &Mailbox,
    apply: bool,
) -> Result<Collected, Error> {
    if apply {
        // What was listed is what is added: the mailbox the offer was made from.
        if !room.holds(where_at) || !room.path().is_file() {
            return Err(Error::Uncached {
                msgid: where_at.msgid.clone(),
            });
        }
        return review::trailers(series, room, git, true);
    }
    let cache = cache.ok_or(Error::Uncached {
        msgid: where_at.msgid.clone(),
    })?;
    room.fill(cache)?;
    review::trailers(series, room, git, false)
}

/// How far the worker is through a job, as the page says of it. Empty when it is nothing
/// to say.
fn said(stage: Stage) -> &'static str {
    match stage {
        Stage::Fetching { revalidating } => {
            if revalidating {
                "checking the archive"
            } else {
                "fetching from the archive"
            }
        }
        Stage::UpToDate => "",
        Stage::Decoding => "decoding",
        Stage::Placing => "placing the replies",
    }
}

/// Hands the worker's news to the page. `Some` ends the session.
fn inbox(rx: &Receiver<Message>, app: &mut App) -> Result<Option<Outcome>, Failure> {
    loop {
        match rx.try_recv() {
            Ok(Message::Stage(stage)) => app.heard(stage),
            Ok(Message::Loaded(loaded)) => {
                app.done();
                app.loaded(*loaded)?;
            }
            Ok(Message::Surveyed(surveyed)) => {
                app.done();
                app.surveyed(*surveyed)?;
            }
            Ok(Message::Read(read)) => {
                app.done();
                app.read(*read);
            }
            Ok(Message::Trailers(asked)) => {
                app.done();
                app.offered(*asked);
            }
            Ok(Message::Checked(checked)) => {
                app.done();
                app.checked(*checked);
            }
            Ok(Message::Carried(carried)) => {
                app.done();
                app.carried(*carried);
            }
            Ok(Message::Wrote(wrote)) => {
                app.done();
                app.wrote(*wrote);
            }
            Ok(Message::Signal(signal)) => return Ok(Some(Outcome::Signal(signal))),
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => {
                return Err(
                    io::Error::other("what was asked of the worker never came back").into(),
                );
            }
        }
    }
}

/// What stands between the two bars.
enum Phase {
    /// A note, while the worker reads what the page is to show.
    Loading {
        note: String,
    },
    /// A note: there is nothing to place, or it could not be read.
    Idle {
        note: String,
    },
    Showing {
        thread: AnchoredThread,
        view: View,
    },
}

/// What b4 said of the trailers of a series' review, over the page, and what adds what it
/// found.
struct Offer {
    /// Of the series on this branch.
    branch: String,
    version: u32,
    /// b4's words.
    said: String,
    /// What adds the trailers, when there are some to add and they were not added.
    apply: Option<ActionPlan>,
    /// How far `said` is scrolled.
    top: u16,
}

impl Offer {
    /// What the box shows: b4's words, and the command that adds what it found.
    fn text(&self) -> String {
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

struct App {
    /// What the page is about.
    mode: Mode,
    phase: Phase,
    /// What the page says of the thread beyond what the thread holds.
    sheet: Sheet,
    /// The worker's queue.
    worker: Sender<Job>,
    /// The jobs still out, the last given last, each with whether the session waits for it
    /// at its end.
    out: Vec<(&'static str, bool)>,
    /// The review the page is about, when it is about one: a series' branch and a version.
    about: Option<(String, u32)>,
    /// Whether a thread the cache holds is asked about again.
    asks: Revalidate,
    /// Why the thread shown is not the archive's latest word, when it is not.
    notice: Option<String>,
    /// What the last key did, until the next one.
    remark: Option<String>,
    /// Whether nothing was shown yet: a failure before then is the end.
    first: bool,
    help: bool,
    /// The box over the page that says what b4 found of the trailers of a series.
    offer: Option<Offer>,
    /// The panel over the page: what is done about the series before it is sent.
    flight: Option<Flight>,
    /// What goes on once the step running before the person came back.
    after: Option<After>,
    /// The room of the mailbox for b4, which the thread that ends the session takes away.
    posted: Arc<Mutex<Posted>>,
}

impl App {
    /// The page before anything was read, with the first job on its way to the worker.
    fn start(
        mode: Mode,
        asks: Revalidate,
        worker: Sender<Job>,
        posted: Arc<Mutex<Posted>>,
    ) -> Self {
        let (phase, first) = match &mode {
            Mode::Open { source } => (
                Phase::Loading {
                    note: String::from("loading the thread…"),
                },
                Job::Open {
                    source: source.clone(),
                    revalidate: asks,
                },
            ),
            Mode::Bench(bench) => (
                Phase::Loading {
                    note: String::from("finding the series…"),
                },
                Job::Survey {
                    dir: bench.root().to_path_buf(),
                    revalidate: asks,
                },
            ),
        };
        let mut app = Self {
            mode,
            phase,
            sheet: Sheet::default(),
            worker,
            out: Vec::new(),
            about: None,
            asks: Revalidate::WhenStale,
            notice: None,
            remark: None,
            first: true,
            help: false,
            offer: None,
            flight: None,
            after: None,
            posted,
        };
        app.give(first);
        app
    }

    /// Whether the page is about the series of a repository.
    fn is_bench(&self) -> bool {
        matches!(self.mode, Mode::Bench(_))
    }

    /// Whether the thread came from the archive, which can be asked about it again.
    fn is_archived(&self) -> bool {
        matches!(
            self.mode,
            Mode::Open {
                source: ThreadOrigin::Lore(_)
            }
        )
    }

    /// The keys the page answers to, as the help lists them.
    fn keys(&self) -> impl Iterator<Item = &'static (&'static str, &'static str)> {
        // The panel over the page answers to its own keys alone.
        let (keys, more): (_, &[(&str, &str)]) = if self.flight.is_some() {
            (FLIGHT_KEYS, &[])
        } else {
            match self.mode {
                Mode::Bench(_) => (KEYS, BENCH_KEYS),
                Mode::Open { .. } if self.is_archived() => (KEYS, OPEN_KEYS),
                Mode::Open { .. } => (KEYS, &[]),
            }
        };
        keys.iter().chain(more.iter())
    }

    /// Whether a worker is still to report, and so a key is looked for often.
    fn is_waiting(&self) -> bool {
        !self.out.is_empty() || matches!(self.phase, Phase::Loading { .. })
    }

    /// What the worker is doing, when it is doing something: the job it took first, the
    /// others waiting behind it.
    fn busy(&self) -> Option<String> {
        self.out.first().map(|(what, _)| format!("{what}…"))
    }

    /// Whether a job is out that the session waits for at its end: b4 rewriting the commits
    /// of the series, or writing into a room of the job's.
    fn waits_for_b4(&self) -> bool {
        self.out.iter().any(|(_, whole)| *whole)
    }

    /// Gives the job to the worker, and the status line something to say of it.
    fn give(&mut self, job: Job) {
        let whole = job.whole();
        self.out.push((job.what(), whole));
        let _ = self.worker.send(job);
    }

    /// Takes the job the worker reported on as done. The worker runs the jobs one after
    /// another, and reports each as it ends: the one reported on is the one out longest, the
    /// others waiting behind it.
    fn done(&mut self) {
        if !self.out.is_empty() {
            self.out.remove(0);
        }
        if self.out.is_empty() {
            // Until the reader asks again, a thread the cache holds is asked about only
            // once its copy is stale.
            self.asks = Revalidate::WhenStale;
        }
    }

    /// Takes note of how far the worker is through a job, while it is something to say.
    fn heard(&mut self, stage: Stage) {
        let said = said(stage);
        if said.is_empty() {
            return;
        }
        if let Phase::Loading { note } = &mut self.phase {
            *note = format!("{said}…");
        }
        if let Some(out) = self.out.first_mut() {
            out.0 = said;
        }
    }

    /// A thread brought in: the page shows it, or keeps the one it has.
    fn loaded(&mut self, loaded: Result<(AnchoredThread, LoadInfo), Error>) -> Result<(), Failure> {
        let (thread, info) = match loaded {
            Ok(loaded) => loaded,
            // That nothing can be shown is the end; that a refresh failed is a remark.
            Err(error) if self.first => return Err(error.into()),
            Err(error) => {
                self.notice = Some(error.to_string());
                return Ok(());
            }
        };
        self.first = false;
        self.notice = info.error.map(|why| format!("cached copy: {why}"));
        if let Phase::Showing {
            thread: before,
            view,
        } = &mut self.phase
        {
            view.rebind(before, &thread);
            *before = thread;
        } else {
            let view = View::new(&thread);
            self.phase = Phase::Showing { thread, view };
        }
        Ok(())
    }

    /// The series as the repository holds them now. The page goes on the one shown, which
    /// stays so by name.
    fn surveyed(
        &mut self,
        surveyed: Result<(local::Workspace, Vec<Read>), Error>,
    ) -> Result<(), Failure> {
        let surveyed = match surveyed {
            Ok(surveyed) => surveyed,
            Err(error) if self.first => return Err(error.into()),
            Err(error) => {
                self.notice = Some(error.to_string());
                return Ok(());
            }
        };
        self.first = false;
        let Mode::Bench(bench) = &mut self.mode else {
            return Ok(());
        };
        let (workspace, reads) = surveyed;
        self.remark = bench
            .adopt(workspace)
            .err()
            .map(|asked| format!("no series b4 prep manages is on a branch named `{asked}`"));
        // What came of each series is kept against the series as the survey found it.
        for read in reads {
            bench.read(read);
        }
        // The panel over the page says what the series is now, and goes with the series gone.
        let shown = bench.current();
        let gone = self
            .flight
            .as_ref()
            .is_some_and(|flight| shown.is_none_or(|series| series.branch != flight.branch));
        if gone {
            self.flight = None;
        } else if let Some(series) = shown
            && let Some(flight) = &mut self.flight
        {
            // What was written out stood for the series as the repository held it when b4 was
            // asked: taken in again as another one, it stands for nothing, and is asked for
            // again where the tab is entered.
            if flight.is_written_out()
                && let Ok(git) = Git::at(bench.root())
                && flight.stands(&git).is_err()
            {
                flight.stale();
            }
            flight.adopt(series);
        }
        self.enter();
        Ok(())
    }

    /// Keeps what the review of a version came to, and shows it when the page is about it.
    fn read(&mut self, read: Read) {
        let about = self.about.as_ref() == Some(&(read.branch.clone(), read.version));
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        bench.read(read);
        if about {
            self.enter();
        }
    }

    /// Puts the page on what the series shown has: a review read, a note of what its review
    /// comes to, or a note while the worker reads it.
    fn enter(&mut self) {
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let Some(series) = bench.current() else {
            self.about = None;
            self.phase = Phase::Idle {
                note: format!("No series b4 prep manages in {}", bench.root().display()),
            };
            return;
        };
        let branch = series.branch.clone();
        let page = bench.page();
        self.about = match &page {
            Page::Review(review) => Some((branch.clone(), review.version)),
            Page::Unread { version, .. } | Page::Coming { version } => {
                Some((branch.clone(), *version))
            }
            Page::NotSent => None,
        };
        match page {
            Page::Review(review) => {
                let thread = review.on_branch();
                self.sheet = bench.sheet(review);
                self.notice = review
                    .notice
                    .clone()
                    .map(|why| format!("cached copy: {why}"));
                let view = View::new(&thread);
                self.phase = Phase::Showing { thread, view };
            }
            Page::NotSent => {
                self.phase = Phase::Idle {
                    note: format!("{branch} has not been sent yet: there is no review to place."),
                };
            }
            Page::Unread { version, why } => {
                self.phase = Phase::Idle {
                    note: format!("The review of v{version} of {branch} could not be read:\n{why}"),
                };
            }
            Page::Coming { version } => {
                self.phase = Phase::Loading {
                    note: format!("reading the review of v{version} of {branch}…"),
                };
                if let Some((_, version)) = bench.wanted() {
                    let job = Job::Review {
                        dir: bench.root().to_path_buf(),
                        series: Box::new(series.clone()),
                        version,
                        revalidate: self.asks,
                    };
                    self.give(job);
                }
            }
        }
    }

    /// Ticks the comment under the mark as seen to, or unticks it, and says which.
    fn tick(&mut self) {
        let (Phase::Showing { thread, view, .. }, Some(version)) =
            (&self.phase, self.sheet.review_of)
        else {
            return;
        };
        let Some(comment) = view.rows()[view.cursor()].comment() else {
            return;
        };
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let msgid = &thread.comments[comment].msgid;
        match bench.toggle(version, msgid) {
            Ok(now) => {
                self.sheet.ticked[comment] = now;
                self.remark = Some(if now {
                    String::from("ticked")
                } else {
                    String::from("unticked")
                });
            }
            Err(why) => self.remark = Some(why),
        }
    }

    /// Makes the page show the version before the one shown, or the one after, when the
    /// series sent one.
    fn step_version(&mut self, forward: bool) {
        if let Mode::Bench(bench) = &mut self.mode
            && bench.step_version(forward)
        {
            self.enter();
        }
    }

    /// Makes the series before the one shown, or the one after, the one shown.
    fn step_series(&mut self, forward: bool) {
        if let Mode::Bench(bench) = &mut self.mode
            && bench.step_series(forward)
        {
            self.enter();
        }
    }

    /// Asks the worker for everything the page is about again.
    fn refresh(&mut self) {
        self.asks = Revalidate::Always;
        let job = match &self.mode {
            Mode::Open { source } => Job::Open {
                source: source.clone(),
                revalidate: Revalidate::Always,
            },
            Mode::Bench(bench) => Job::Survey {
                dir: bench.root().to_path_buf(),
                revalidate: Revalidate::Always,
            },
        };
        self.give(job);
    }

    /// Whether the worker can be asked again: it is busy with nothing, and there is something
    /// behind the page to ask.
    fn can_refresh(&self) -> bool {
        self.out.is_empty() && (self.is_bench() || self.is_archived())
    }

    /// Asks b4 which trailers the review of the version shown collected. What comes of it is
    /// said in a box over the page.
    fn ask_trailers(&mut self) {
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let Some(series) = bench.current() else {
            return;
        };
        if !self.out.is_empty() {
            self.remark = Some(String::from(BUSY));
            return;
        }
        // Of the version whose review the page shows.
        let version = self
            .about
            .as_ref()
            .map(|(_, version)| *version)
            .or_else(|| series.last_sent());
        let Some(version) = version else {
            self.remark = Some(format!(
                "{} has not been sent yet: there is no review to collect trailers from",
                series.branch
            ));
            return;
        };
        match series.thread_of(version) {
            Ok(where_at) => {
                // The room for the mailbox is made here, before b4 is asked: it is the
                // session's to take away, however the session ends and whatever b4 is doing.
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
                let job = Job::Trailers {
                    dir: bench.root().to_path_buf(),
                    series: Box::new(series.clone()),
                    version,
                    where_at,
                    room,
                    apply: false,
                };
                self.give(job);
            }
            Err(error) => self.remark = Some(error.to_string()),
        }
    }

    /// b4's answer about the trailers of a series: the box over the page says what came of
    /// it, and offers to add what was found.
    fn offered(&mut self, asked: Asked) {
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
    fn add_trailers(&mut self) {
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
    fn scroll_offer(&mut self, by: i16) {
        if let Some(offer) = self.offer.as_mut() {
            offer.top = offer.top.saturating_add_signed(by);
        }
    }

    /// Takes the room of the mailbox back once b4 is not adding: the offer is over, or the
    /// box was closed. While b4 adds it reads the mail, and the room stays until it is done.
    fn clear_room(&mut self) {
        if !self.waits_for_b4() {
            self.posted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take_back();
        }
    }

    /// Reads the series again as the repository holds them now, asking the archive only
    /// about a thread whose copy is stale.
    fn read_again(&mut self) {
        let Mode::Bench(bench) = &self.mode else {
            return;
        };
        let job = Job::Survey {
            dir: bench.root().to_path_buf(),
            revalidate: Revalidate::WhenStale,
        };
        self.give(job);
    }

    /// The series shown and the top of its work tree, when the page is about one.
    fn held(&self) -> Option<(PathBuf, Series)> {
        let Mode::Bench(bench) = &self.mode else {
            return None;
        };
        Some((bench.root().to_path_buf(), bench.current()?.clone()))
    }

    /// Says why nothing was done: where the panel over the page stands it is said there, else
    /// on the page.
    fn says(&mut self, why: String) {
        if let Some(flight) = &mut self.flight {
            flight.remark = Some(why);
        } else {
            self.remark = Some(why);
        }
    }

    /// Stands the panel over the page: what is done about the series shown before it is
    /// sent. b4 is asked first what the checker said of the patches.
    fn fly(&mut self) {
        if !self.out.is_empty() {
            self.remark = Some(String::from(BUSY));
            return;
        }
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
    fn check(&mut self) {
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
    fn checked(&mut self, answer: Checked) {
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
    fn carried(&mut self, carried: Carried) {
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
    fn wrote(&mut self, answer: Wrote) {
        if let Some(flight) = self
            .flight
            .as_mut()
            .filter(|flight| flight.branch == answer.branch)
        {
            flight.wrote(answer.answer);
        }
    }

    /// Has b4 do `did` with the cover letter of the series shown. b4 is asked one thing at a
    /// time: while it is asked something else, the panel says so.
    fn with_the_letter(&mut self, did: Letter) {
        if !self.out.is_empty() {
            self.says(String::from(BUSY));
            return;
        }
        let Some((dir, series, kept)) = self.held().and_then(|(dir, series)| {
            self.flight
                .as_ref()
                .map(|flight| (dir, series, flight.kept().to_vec()))
        }) else {
            return;
        };
        if did == Letter::Write && kept.iter().all(|kept| *kept) {
            self.says(String::from(
                "every recipient is kept: the letter is as it goes out.",
            ));
            return;
        }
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
    fn write_out(&mut self) {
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
    fn not_signing(&mut self) {
        if !self.out.is_empty() {
            self.says(String::from(BUSY));
            return;
        }
        if let Some(flight) = &mut self.flight {
            flight.toggle_sign();
        }
        self.write_out();
    }

    /// Whether the messages b4 wrote out stand for the series as the repository holds it now,
    /// as what says so of a send from the command line: the series at the same commit, in the
    /// work tree with it checked out still, without changes not committed. `Err` says why not,
    /// or why it could not be told.
    fn stands(&self, dir: &Path) -> Result<(), String> {
        let flight = self
            .flight
            .as_ref()
            .ok_or_else(|| String::from("no series is held to send"))?;
        flight.stands(&Git::at(dir).map_err(|error| error.to_string())?)
    }

    /// Has the messages written out again, for the series as the repository holds it now,
    /// saying why over the tab: nothing goes out that was not looked over.
    fn write_out_again(&mut self, why: String) {
        self.says(format!(
            "{why}: they are written out again before anything is asked."
        ));
        if let Some(flight) = &mut self.flight {
            flight.stale();
        }
        self.write_out();
    }

    /// Asks, over the tab, whether what would go out goes out. Nothing is sent that was not
    /// written out and looked over first.
    fn ask_to_send(&mut self) {
        if !self.out.is_empty() {
            self.says(String::from(BUSY));
            return;
        }
        let Some((dir, series, sign, written)) = self.held().and_then(|(dir, series)| {
            self.flight
                .as_ref()
                .map(|flight| (dir, series, flight.sign(), flight.is_written_out()))
        }) else {
            return;
        };
        if !written {
            self.says(String::from(
                "b4 has not written the messages out, and nothing is sent unseen: r asks b4 again.",
            ));
            return;
        }
        // The messages were looked over for one series, and go out for it alone: one the
        // repository holds otherwise now has them written out again first.
        if let Err(why) = self.stands(&dir) {
            self.write_out_again(why);
            return;
        }
        let steps = (
            send::step(&series, Whom::Myself, sign),
            send::step(&series, Whom::Everyone, sign),
        );
        let (to_myself, to_everyone) = match steps {
            (Ok(to_myself), Ok(to_everyone)) => (to_myself, to_everyone),
            (Err(why), _) | (_, Err(why)) => {
                self.says(why.to_string());
                return;
            }
        };
        if let Some(flight) = &mut self.flight {
            flight.ask_to_send(to_myself, to_everyone);
        }
    }

    /// Opens the finding under the mark in the editor, at its line. The patch is stopped at
    /// first, as the checker saw it; what the editor changes in it is folded in once the editor
    /// is done.
    fn fix_finding(&mut self) -> Action {
        if !self.out.is_empty() {
            self.says(String::from(BUSY));
            return Action::None;
        }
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
                Action::Before(Before {
                    step: open,
                    env,
                    sends: false,
                })
            }
            Err(why) => {
                self.says(why);
                Action::None
            }
        }
    }

    /// Opens the cover letter in the editor, by way of b4.
    fn edit_letter(&mut self) -> Action {
        if !self.out.is_empty() {
            self.says(String::from(BUSY));
            return Action::None;
        }
        let Some((dir, series)) = self.held() else {
            return Action::None;
        };
        match letter_opened(&dir, &series) {
            Ok((step, env)) => {
                self.after = Some(After::Letter);
                Action::Before(Before {
                    step,
                    env,
                    sends: false,
                })
            }
            Err(why) => {
                self.says(why);
                Action::None
            }
        }
    }

    /// What goes on once the step that ran before the person came back, however it ended.
    fn came_back(&mut self, before: Before, answer: Result<Option<i32>, Error>) {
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
            Some(After::Sent { whom }) => {
                // b4 tags the version it sent: what the branch says is read again.
                self.read_again();
                if let Some(flight) = &mut self.flight {
                    flight.stale();
                    flight.remark = Some(match (&answer, whom) {
                        (Ok(()), Whom::Myself) => String::from("b4 sent the series to you alone."),
                        (Ok(()), Whom::Everyone) => {
                            String::from("b4 sent the series to everyone it is addressed to.")
                        }
                        (Err(why), _) => why.clone(),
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    None,
    Quit,
    /// A step is to run where the person sees it, an editor or b4 asking before it sends.
    Before(Before),
}

/// A step to run where the person sees it, with the terminal theirs meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Before {
    step: ActionStep,
    /// What every program run for the repository finds in its environment.
    env: BTreeMap<OsString, OsString>,
    /// It sends mail: as nothing else does, it runs only where the person answers.
    sends: bool,
}

/// What goes on once the step that ran before the person came back.
enum After {
    /// The editor was on a finding: what it left is folded into the patch, and the patches
    /// after it put back on top.
    Fix(Box<Fix>),
    /// The editor was on the cover letter.
    Letter,
    /// b4 was let to send the series, to `whom`.
    Sent { whom: Whom },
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
    if app.offer.is_some() {
        return offered(app, key.code);
    }
    if app.flight.is_some() {
        return flighted(app, key.code);
    }
    if key.code == KeyCode::Char('q') || key.code == KeyCode::Esc {
        return Action::Quit;
    }
    if app.help || key.code == KeyCode::Char('?') {
        app.help = !app.help;
        return Action::None;
    }
    app.remark = None;
    if app.is_bench() {
        match key.code {
            KeyCode::Char('x') => app.tick(),
            KeyCode::Char('h') => app.step_series(false),
            KeyCode::Char('l') => app.step_series(true),
            KeyCode::Char('[') => app.step_version(false),
            KeyCode::Char(']') => app.step_version(true),
            KeyCode::Char('H') => app.step_series(false),
            KeyCode::Char('L') => app.step_series(true),
            KeyCode::Char('r') if app.can_refresh() => app.refresh(),
            KeyCode::Char('T') => app.ask_trailers(),
            KeyCode::Char('p') => app.fly(),
            _ => {}
        }
    } else if key.code == KeyCode::Char('r') && app.can_refresh() {
        app.refresh();
    }
    let bench = app.is_bench();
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
        KeyCode::Char(']') if !bench => view.show_series(thread, true),
        KeyCode::Char('[') if !bench => view.show_series(thread, false),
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
        _ => {}
    }
    Action::None
}

/// What a key does while the box of trailers is over the page: the page under it answers
/// nothing until the box is gone.
fn offered(app: &mut App, key: KeyCode) -> Action {
    if app.help {
        app.help = false;
        return Action::None;
    }
    match key {
        KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('T') => {
            app.offer = None;
            app.clear_room();
        }
        KeyCode::Char('?') => app.help = true,
        KeyCode::Char('y') => app.add_trailers(),
        KeyCode::Char('j') | KeyCode::Down => app.scroll_offer(1),
        KeyCode::Char('k') | KeyCode::Up => app.scroll_offer(-1),
        _ => {}
    }
    Action::None
}

/// What a key does while the panel stands over the page: the page under it answers nothing
/// until the panel is gone.
fn flighted(app: &mut App, key: KeyCode) -> Action {
    if app.help {
        app.help = false;
        return Action::None;
    }
    if app
        .flight
        .as_ref()
        .is_some_and(|flight| flight.confirm.is_some())
    {
        return confirming(app, key);
    }
    if key == KeyCode::Char('?') {
        app.help = true;
        return Action::None;
    }
    if matches!(key, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('p')) {
        app.flight = None;
        return Action::None;
    }
    let Some(flight) = app.flight.as_mut() else {
        return Action::None;
    };
    let mut written_out = false;
    match key {
        KeyCode::Tab | KeyCode::BackTab => written_out = flight.step_tab(key == KeyCode::Tab),
        KeyCode::Char('j') | KeyCode::Down => flight.step_mark(1),
        KeyCode::Char('k') | KeyCode::Up => flight.step_mark(-1),
        KeyCode::Char('J') | KeyCode::PageDown => flight.scroll(1),
        KeyCode::Char('K') | KeyCode::PageUp => flight.scroll(-1),
        _ => {}
    }
    if written_out {
        app.write_out();
        return Action::None;
    }
    let tab = app
        .flight
        .as_ref()
        .map_or(Tab::Checks, |flight| flight.tab());
    match (tab, key) {
        (Tab::Checks, KeyCode::Char('r')) => {
            if app.out.is_empty() {
                app.check();
            } else {
                app.says(String::from(BUSY));
            }
        }
        (Tab::Cover, KeyCode::Char('r')) => app.read_again(),
        (Tab::Send, KeyCode::Char('r')) => app.write_out(),
        (Tab::Checks, KeyCode::Enter) => return app.fix_finding(),
        (Tab::Cover, KeyCode::Enter) => app.with_the_letter(Letter::Write),
        (Tab::Cover, KeyCode::Char(' ')) => {
            if let Some(flight) = &mut app.flight {
                flight.toggle_kept();
            }
        }
        (Tab::Cover, KeyCode::Char('c')) => app.with_the_letter(Letter::Collect),
        (Tab::Cover, KeyCode::Char('e')) => return app.edit_letter(),
        (Tab::Send, KeyCode::Enter) => {
            if let Some(flight) = &mut app.flight {
                flight.open_message();
            }
        }
        (Tab::Send, KeyCode::Char('s')) => app.ask_to_send(),
        (Tab::Send, KeyCode::Char('S')) => app.not_signing(),
        _ => {}
    }
    Action::None
}

/// What a key does while the box asks whether anything goes out: a second yes sends what is
/// under the mark, and only there where the person answers b4; anything else sends nothing.
fn confirming(app: &mut App, key: KeyCode) -> Action {
    let Some(flight) = app.flight.as_mut() else {
        return Action::None;
    };
    match key {
        KeyCode::Char('y') => {
            let Some((step, whom)) = flight.said_yes() else {
                return Action::None;
            };
            let Some((dir, _)) = app.held() else {
                return Action::None;
            };
            // What was looked over goes out for the series it was written out for, as the
            // repository holds it now and from the work tree it had then, and for no other.
            if let Err(why) = app.stands(&dir) {
                if let Some(flight) = &mut app.flight {
                    flight.confirm = None;
                }
                app.write_out_again(why);
                return Action::None;
            }
            return match Git::at(&dir) {
                Ok(git) => {
                    app.after = Some(After::Sent { whom });
                    if let Some(flight) = &mut app.flight {
                        flight.confirm = None;
                    }
                    Action::Before(Before {
                        step,
                        env: git.environment().clone(),
                        sends: true,
                    })
                }
                // Nothing runs without it: the box stays, and says why.
                Err(error) => {
                    if let Some(flight) = &mut app.flight {
                        flight.remark = Some(error.to_string());
                    }
                    Action::None
                }
            };
        }
        KeyCode::Tab
        | KeyCode::BackTab
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Char('h')
        | KeyCode::Char('l') => flight.move_the_mark(),
        KeyCode::Char('c') => {
            if let Some(command) = flight.command_under_the_mark() {
                copy(&command);
                flight.remark = Some(format!(
                    "{command}\nis copied, where the terminal keeps what is copied."
                ));
            }
        }
        _ => flight.confirm = None,
    }
    Action::None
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

/// What the program is doing, at the right of the status line.
fn state(app: &App) -> Vec<Span<'static>> {
    if let Some(busy) = app.busy() {
        return vec![busy.into()];
    }
    if app.flight.is_some() {
        return vec!["Tab · j k · Enter · r · ? keys · Esc closes".dim()];
    }
    if let Some(offer) = &app.offer {
        let adding = if offer.apply.is_some() {
            "y adds them to the patches · "
        } else {
            ""
        };
        return vec![format!("{adding}j k scroll · Esc closes").dim()];
    }
    if let Some(remark) = &app.remark {
        return vec![remark.clone().yellow()];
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
    let shown = match &app.mode {
        Mode::Bench(bench) => bench.current(),
        Mode::Open { .. } => None,
    };
    match &mut app.phase {
        Phase::Loading { note } => {
            frame.render_widget(top_of(shown, bar.width), bar);
            frame.render_widget(Paragraph::new(note.as_str()).centered(), body);
            frame.render_widget(Paragraph::new(format!(" loreroll · {note}")), status);
        }
        Phase::Idle { note } => {
            frame.render_widget(top_of(shown, bar.width), bar);
            frame.render_widget(Paragraph::new(note.as_str()).centered(), body);
            frame.render_widget(
                render::bar(status.width, vec![" loreroll · ".dim()], state),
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
    if let Some(offer) = &app.offer {
        draw_offer(frame, offer);
    }
    if let Some(panel) = &app.flight {
        flight::draw(frame, panel);
    }
    if app.help {
        let keys: Vec<Line> = app
            .keys()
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

/// The box over the page that says what b4 found of the trailers of a series, and the command
/// that adds them.
fn draw_offer(frame: &mut Frame, offer: &Offer) {
    let width = 100.min(frame.area().width);
    let text = offer.text();
    let lines = render::wrap(&text, usize::from(width.saturating_sub(2)));
    let shown = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    // The box leaves a line above and below it.
    let height = shown
        .saturating_add(2)
        .min(frame.area().height.saturating_sub(2));
    // Scrolled no further than its last line.
    let top = offer
        .top
        .min(shown.saturating_sub(height.saturating_sub(2)));
    let area = centered(frame.area(), width, height);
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

/// Puts `text` where the terminal keeps what is copied, for the person to paste elsewhere:
/// told to the terminal itself, which one that keeps nothing of the kind ignores.
fn copy(text: &str) {
    let kept = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = io::stdout().lock();
    let _ = write!(out, "\x1b]52;c;{kept}\x07");
    let _ = out.flush();
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::fixture;
    use crate::tui::bench::{review, series};
    use crate::tui::view::Row;
    use loreroll_core::model::{ActionPlan, ActionStep, LoreLocator, MsgId, Risk};
    use loreroll_core::send::Outgoing;
    use loreroll_core::store::Store;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn pressed(code: KeyCode) -> KeyEvent {
        key(code, KeyModifiers::NONE)
    }

    /// A thread the archive holds.
    fn lore() -> ThreadOrigin {
        ThreadOrigin::Lore(LoreLocator {
            base_url: String::from("https://lore.kernel.org"),
            inbox: String::from("all"),
            msgid: MsgId::new("cover@example.org"),
        })
    }

    /// The interface as a session starts it. What it gives the worker is kept for the test
    /// to look at instead of being done.
    fn started(mode: Mode) -> (App, Receiver<Job>) {
        let (worker, given) = mpsc::channel();
        let posted = Arc::new(Mutex::new(Posted::default()));
        (
            App::start(mode, Revalidate::WhenStale, worker, posted),
            given,
        )
    }

    /// The interface with the fixture's thread shown, as `open` leaves it once it came.
    fn showing() -> (App, Receiver<Job>) {
        let (mut app, given) = started(Mode::Open { source: lore() });
        assert!(
            matches!(given.try_recv(), Ok(Job::Open { .. })),
            "the thread is asked for first"
        );
        app.first = false;
        app.done();
        let thread = fixture::thread();
        let view = View::new(&thread);
        app.phase = Phase::Showing { thread, view };
        (app, given)
    }

    /// The interface of the workbench once the repository's `series` were read, each with
    /// the review of what it sent last.
    fn workbench(series: Vec<Series>, store: Option<Arc<Store>>) -> (App, Receiver<Job>) {
        let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(
            PathBuf::from("/repo"),
            None,
            store,
        ))));
        assert!(
            matches!(given.try_recv(), Ok(Job::Survey { .. })),
            "the series are asked for first"
        );
        let reads = series
            .iter()
            .filter_map(|series| {
                let version = series.last_sent()?;
                Some(Read {
                    branch: series.branch.clone(),
                    tip: series.tip.clone(),
                    version,
                    result: Ok(review(&series.branch, version, None)),
                })
            })
            .collect();
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(series, "/repo"),
            reads,
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        (app, given)
    }

    fn workspace(series: Vec<Series>, root: &str) -> local::Workspace {
        local::Workspace {
            root: PathBuf::from(root),
            current: None,
            series,
            unreadable: Vec::new(),
        }
    }

    fn selected(app: &App) -> Row {
        let Phase::Showing { view, .. } = &app.phase else {
            panic!("a thread is shown");
        };
        view.rows()[view.cursor()]
    }

    /// What the page says where a thread would be.
    fn note(app: &App) -> &str {
        match &app.phase {
            Phase::Loading { note } | Phase::Idle { note } => note,
            Phase::Showing { .. } => panic!("a thread is shown"),
        }
    }

    #[test]
    fn the_keys_walk_the_column() {
        let (mut app, _) = showing();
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
        let (mut app, _) = showing();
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
    fn quitting_needs_no_thread_and_refreshing_needs_an_idle_page() {
        let (mut loading, given) = started(Mode::Open { source: lore() });
        assert!(
            matches!(given.try_recv(), Ok(Job::Open { .. })),
            "the thread is asked for first"
        );
        assert_eq!(
            on_key(&mut loading, pressed(KeyCode::Char('r'))),
            Action::None,
            "nothing can be refreshed while the first copy is still coming"
        );
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(on_key(&mut loading, pressed(KeyCode::Tab)), Action::None);
        assert_eq!(
            on_key(&mut loading, pressed(KeyCode::Char('q'))),
            Action::Quit
        );

        let (mut app, given) = showing();
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Open {
                    revalidate: Revalidate::Always,
                    ..
                })
            ),
            "the archive is asked about the thread again"
        );
        assert_eq!(app.busy().as_deref(), Some("checking the archive…"));
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('r'))),
            Action::None,
            "not while it is being asked"
        );
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(
            on_key(&mut app, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Action::Quit
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::Quit);
    }

    #[test]
    fn a_thread_that_came_from_a_file_is_not_asked_of_the_archive() {
        let (mut app, given) = showing();
        app.mode = Mode::Open {
            source: ThreadOrigin::Stdin,
        };
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('r'))),
            Action::None,
            "there is nothing behind the thread to ask"
        );
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(app.keys().count(), KEYS.len(), "and the help says so");

        let (app, _) = showing();
        assert_eq!(app.keys().count(), KEYS.len() + OPEN_KEYS.len());
        let (app, _) = workbench(vec![series("b4/probe", &[1])], None);
        assert_eq!(app.keys().count(), KEYS.len() + BENCH_KEYS.len());
    }

    #[test]
    fn a_key_with_alt_or_ctrl_does_nothing() {
        let (mut app, _) = showing();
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
        let (mut app, _) = started(Mode::Open { source: lore() });
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Stage(Stage::Decoding))
            .expect("the stage arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            note(&app),
            "decoding…",
            "a stage is read while the thread is coming"
        );
        assert_eq!(app.busy().as_deref(), Some("decoding…"));

        tx.send(Message::Loaded(Box::new(Err(Error::EmptyThread))))
            .expect("the outcome arrives");
        assert!(
            matches!(inbox(&rx, &mut app), Err(Failure::Core(Error::EmptyThread))),
            "a thread that never comes is the end"
        );

        let (mut app, _) = showing();
        let before = selected(&app);
        tx.send(Message::Loaded(Box::new(Ok((
            fixture::thread(),
            LoadInfo::default(),
        )))))
        .expect("the outcome arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            selected(&app),
            before,
            "a thread brought in again leaves the page where it is"
        );
        assert!(app.notice.is_none() && !app.is_waiting());

        tx.send(Message::Loaded(Box::new(Err(Error::EmptyThread))))
            .expect("the failure arrives");
        assert!(
            matches!(inbox(&rx, &mut app), Ok(None)),
            "a refresh that fails is no end once something is shown"
        );
        assert!(app.notice.is_some(), "but it is said");

        tx.send(Message::Signal(SIGTERM))
            .expect("the signal arrives");
        assert!(matches!(
            inbox(&rx, &mut app),
            Ok(Some(Outcome::Signal(SIGTERM)))
        ));
    }

    #[test]
    fn a_review_of_an_earlier_version_is_read_again_once_the_branch_moved_on() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1, 2])], None);
        // The version before the last one is shown, its review placed on the branch as it
        // stood.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
        assert!(
            matches!(given.try_recv(), Ok(Job::Review { version: 1, .. })),
            "the review of the version before is asked for"
        );
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Read(Box::new(Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip"),
            version: 1,
            result: Ok(review("b4/probe", 1, None)),
        })))
        .expect("the review arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(app.sheet.review_of, Some(1));

        // The branch moved on, and the series were read again. What was placed on the branch
        // as it stood is not shown: the version shown is asked for again, for the branch as it
        // stands.
        let mut moved = series("b4/probe", &[1, 2, 3]);
        moved.tip = String::from("tip-2");
        let reads = vec![Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip-2"),
            version: 3,
            result: Ok(review("b4/probe", 3, None)),
        }];
        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(vec![moved], "/repo"),
            reads,
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(note(&app), "reading the review of v1 of b4/probe…");
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Review { dir, series, version: 1, .. })
                    if dir == Path::new("/repo") && series.tip == "tip-2"
            ),
            "the review is read again for the branch as it stands"
        );

        // What comes of the branch as it stood is not shown.
        tx.send(Message::Read(Box::new(Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip"),
            version: 1,
            result: Ok(review("b4/probe", 1, None)),
        })))
        .expect("the review arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            note(&app),
            "reading the review of v1 of b4/probe…",
            "it is still to be read"
        );

        tx.send(Message::Read(Box::new(Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip-2"),
            version: 1,
            result: Ok(review("b4/probe", 1, None)),
        })))
        .expect("the review arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(app.sheet.review_of, Some(1));
        assert!(!app.is_waiting());
    }

    #[test]
    fn the_workbench_opens_on_the_version_sent_last_and_asks_for_the_ones_before_it() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1, 2])], None);
        assert_eq!(
            (app.sheet.branch.as_deref(), app.sheet.review_of),
            (Some("b4/probe"), Some(2)),
            "the review of the version sent last is shown"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char(']'))), Action::None);
        assert_eq!(
            given.try_recv(),
            Err(TryRecvError::Empty),
            "nothing is after the last version"
        );

        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
        assert_eq!(note(&app), "reading the review of v1 of b4/probe…");
        assert!(
            matches!(given.try_recv(), Ok(Job::Review { dir, version: 1, .. }) if dir == Path::new("/repo")),
            "the review of the version before is asked for"
        );
        assert_eq!(
            app.busy().as_deref(),
            Some("reading the review of a version…")
        );

        let (tx, rx) = mpsc::channel();
        tx.send(Message::Read(Box::new(Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip"),
            version: 1,
            result: Ok(review("b4/probe", 1, None)),
        })))
        .expect("the review arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            app.sheet.review_of,
            Some(1),
            "the review that came is shown"
        );
        assert!(!app.is_waiting());

        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
        assert_eq!(
            app.sheet.review_of,
            Some(1),
            "nothing is before the first version"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char(']'))), Action::None);
        assert_eq!(app.sheet.review_of, Some(2));
        assert_eq!(
            given.try_recv(),
            Err(TryRecvError::Empty),
            "a review in memory is not asked for again"
        );
    }

    #[test]
    fn the_series_shown_changes_one_at_a_time() {
        let (mut app, given) = workbench(
            vec![series("b4/probe", &[1]), series("b4/next", &[1, 2])],
            None,
        );
        assert_eq!(app.sheet.branch.as_deref(), Some("b4/probe"));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('h'))), Action::None);
        assert_eq!(
            app.sheet.branch.as_deref(),
            Some("b4/probe"),
            "nothing is before the first"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('l'))), Action::None);
        assert_eq!(
            (app.sheet.branch.as_deref(), app.sheet.review_of),
            (Some("b4/next"), Some(2))
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('L'))), Action::None);
        assert_eq!(
            app.sheet.branch.as_deref(),
            Some("b4/next"),
            "nothing is after the last"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('H'))), Action::None);
        assert_eq!(app.sheet.branch.as_deref(), Some("b4/probe"));
        assert_eq!(
            given.try_recv(),
            Err(TryRecvError::Empty),
            "both reviews were in memory"
        );
    }

    #[test]
    fn a_series_that_sent_nothing_says_so_and_one_whose_review_was_not_read_says_why() {
        let (app, _) = workbench(vec![series("b4/probe", &[])], None);
        assert_eq!(
            note(&app),
            "b4/probe has not been sent yet: there is no review to place."
        );

        let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(
            PathBuf::from("/repo"),
            Some(String::from("b4/gone")),
            None,
        ))));
        assert!(
            matches!(given.try_recv(), Ok(Job::Survey { .. })),
            "the series are asked for first"
        );
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(Vec::new(), "/repo"),
            Vec::new(),
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(note(&app), "No series b4 prep manages in /repo");
        assert_eq!(
            app.remark.as_deref(),
            Some("no series b4 prep manages is on a branch named `b4/gone`")
        );

        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(vec![series("b4/probe", &[1])], "/repo"),
            vec![Read {
                branch: String::from("b4/probe"),
                tip: String::from("tip"),
                version: 1,
                result: Err(String::from("the archive could not be reached")),
            }],
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            note(&app),
            "The review of v1 of b4/probe could not be read:\nthe archive could not be reached"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Survey { dir, revalidate: Revalidate::Always, .. }) if dir == Path::new("/repo")
            ),
            "asking again gives the worker the survey"
        );
        assert_eq!(
            app.busy().as_deref(),
            Some("asking b4 and the archive about the series…")
        );
    }

    #[test]
    fn a_tick_through_the_workbench_is_kept_and_shown() {
        let state = tempfile::tempdir().expect("a place for the state");
        let store = Store::open(state.path()).expect("the state file opens");
        let (mut app, _) = workbench(vec![series("b4/probe", &[1])], Some(Arc::new(store)));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('n'))), Action::None);
        let comment = selected(&app).comment().expect("the mark is on a comment");
        let msgid = review("b4/probe", 1, None).thread.comments[comment]
            .msgid
            .clone();
        let key = series("b4/probe", &[1]).key().to_string();

        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
        assert_eq!(app.remark.as_deref(), Some("ticked"));
        assert!(app.sheet.ticked[comment]);
        let kept = Store::open(state.path()).expect("the state file opens");
        assert!(
            kept.ticked(&key, 1)
                .expect("the ticks are read")
                .contains(&msgid),
            "the tick is kept under the series"
        );

        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
        assert_eq!(app.remark.as_deref(), Some("unticked"));
        assert!(!app.sheet.ticked[comment]);
        let kept = Store::open(state.path()).expect("the state file opens");
        assert!(kept.ticked(&key, 1).expect("the ticks are read").is_empty());

        // What the last key did gives way to the next one.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('j'))), Action::None);
        assert_eq!(app.remark, None);

        // Without a state file nothing can be ticked, and the page is left as it was.
        let (mut app, _) = workbench(vec![series("b4/probe", &[1])], None);
        on_key(&mut app, pressed(KeyCode::Char('n')));
        let comment = selected(&app).comment().expect("the mark is on a comment");
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
        assert_eq!(
            app.remark.as_deref(),
            Some("the state file could not be opened, so a tick cannot be kept")
        );
        assert!(!app.sheet.ticked[comment]);
    }

    #[test]
    fn the_first_failure_ends_the_workbench_and_a_later_one_is_a_remark() {
        let (mut app, _) = started(Mode::Bench(Box::new(Bench::new(
            PathBuf::from("/repo"),
            None,
            None,
        ))));
        let (tx, rx) = mpsc::channel();
        tx.send(Message::Surveyed(Box::new(Err(Error::EmptyThread))))
            .expect("the failure arrives");
        assert!(
            matches!(inbox(&rx, &mut app), Err(Failure::Core(Error::EmptyThread))),
            "a repository whose series cannot be read is the end"
        );

        let (mut app, _) = workbench(vec![series("b4/probe", &[1])], None);
        tx.send(Message::Surveyed(Box::new(Err(Error::EmptyThread))))
            .expect("the failure arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(
            app.notice.is_some() && !app.is_waiting(),
            "a refresh that failed is said, and nothing is waited for"
        );
        assert!(matches!(app.phase, Phase::Showing { .. }), "the page stays");
    }

    #[test]
    fn a_panic_in_the_worker_is_a_failure_that_says_what_was_being_done() {
        let failure = caught("the review", || -> Result<(), Error> {
            panic!("it broke");
        })
        .expect_err("the panic is a failure");
        assert_eq!(failure.to_string(), "reading the review: it broke");
    }

    impl App {
        fn shows_folded(&self, comment: usize) -> bool {
            let Phase::Showing { view, .. } = &self.phase else {
                panic!("a thread is shown");
            };
            view.is_folded(comment)
        }
    }

    /// What b4 runs to add the trailers it listed, as the box offers it.
    fn adding() -> ActionPlan {
        ActionPlan {
            title: String::from("add the trailers the review of b4/probe collected"),
            steps: vec![ActionStep {
                argv: [
                    "b4",
                    "-n",
                    "--offline-mode",
                    "--no-stdin",
                    "trailers",
                    "-u",
                    "--use-local-mbox",
                    "/kept/thread.mbox",
                    "b4/probe-v1@example.org",
                ]
                .map(String::from)
                .to_vec(),
                stdin: None,
                cwd: PathBuf::from("/repo"),
                env: std::collections::BTreeMap::new(),
                risk: Risk::LocalMutate,
                summary: String::from("adds them"),
            }],
        }
    }

    /// b4's answer about the trailers of the series on `branch`, as the worker brings it in.
    fn answered(result: Result<Collected, String>) -> Message {
        Message::Trailers(Box::new(Asked {
            branch: String::from("b4/probe"),
            version: 1,
            result,
        }))
    }

    /// What the status line says.
    fn said(app: &App) -> String {
        state(app)[0].to_string()
    }

    #[test]
    fn the_room_of_the_mailbox_is_taken_back_when_the_offer_is_over_or_the_session_ends() {
        let room_of = |given: &Receiver<Job>| match given.try_recv() {
            Ok(Job::Trailers { room, .. }) => room,
            other => panic!("b4 is asked about the trailers: {other:?}"),
        };
        let room_stands =
            |room: &Mailbox| room.path().parent().is_some_and(std::path::Path::exists);
        let asked = || {
            let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
            on_key(&mut app, pressed(KeyCode::Char('T')));
            let room = room_of(&given);
            (app, given, room)
        };

        // The box closes while b4 is still being asked: the job keeps the room, and the
        // room is taken away all the same.
        let (mut app, _given, room) = asked();
        assert!(room_stands(&room), "the room is made before b4 is asked");
        on_key(&mut app, pressed(KeyCode::Char('q')));
        assert!(!room_stands(&room), "the room goes with the box");

        // The session ends with the box still up.
        let (app, _given, room) = asked();
        drop(Leaving(Arc::clone(&app.posted)));
        assert!(!room_stands(&room), "the room goes with the session");

        // The box closes while b4 adds: b4 reads the mail, and the room stays until it is done.
        let (mut app, given, room) = asked();
        let (tx, rx) = mpsc::channel();
        tx.send(answered(Ok(Collected::WouldAdd {
            listed: String::from("+ Reviewed-by: Rev <rev@example.org>"),
            apply: adding(),
        })))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert!(
            matches!(given.try_recv(), Ok(Job::Trailers { apply: true, .. })),
            "b4 is let to add them"
        );
        on_key(&mut app, pressed(KeyCode::Char('q')));
        assert!(room_stands(&room), "the room stays while b4 adds");
        tx.send(answered(Ok(Collected::Done(String::from(
            "Trailers updated.",
        )))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(!room_stands(&room), "the room goes once b4 is done");
    }

    #[test]
    fn why_b4_added_nothing_is_the_last_the_worker_said_of_it_whatever_was_said_on_the_way() {
        let (tx, rx) = mpsc::channel();
        for message in [
            Message::Signal(signal_hook::consts::SIGINT),
            answered(Err(String::from("b4 refused"))),
            Message::Signal(signal_hook::consts::SIGTERM),
        ] {
            tx.send(message).expect("it is said on the way");
        }
        assert_eq!(unadded(&rx).as_deref(), Some("b4 refused"));

        // A refusal told of before is not b4's last word.
        let (tx, rx) = mpsc::channel();
        for message in [
            answered(Err(String::from("b4 refused"))),
            answered(Ok(Collected::Done(String::from("Trailers updated.")))),
        ] {
            tx.send(message).expect("it is said on the way");
        }
        assert_eq!(unadded(&rx), None);
    }

    #[test]
    fn the_trailers_are_asked_of_b4_and_added_from_the_box_over_the_page() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
        let (tx, rx) = mpsc::channel();

        on_key(&mut app, pressed(KeyCode::Char('T')));
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Trailers {
                    apply: false,
                    version: 1,
                    ..
                })
            ),
            "b4 is asked which trailers it would add"
        );
        let offer = app.offer.as_ref().expect("the box is over the page");
        assert_eq!(
            (offer.branch.as_str(), offer.version, offer.said.as_str()),
            ("b4/probe", 1, "asking b4…")
        );
        assert_eq!(said(&app), "asking b4 about the trailers…");
        // b4 is asked one thing at a time.
        app.offer = None;
        on_key(&mut app, pressed(KeyCode::Char('T')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert!(
            app.remark
                .as_deref()
                .is_some_and(|remark| remark.starts_with("b4 is being asked something else")),
            "and the page says why nothing happened"
        );

        // b4 lists what it would add: the box says so, with the command that adds them.
        let listed =
            String::from("probe: check the return value\n  + Reviewed-by: Rev <rev@example.org>");
        tx.send(answered(Ok(Collected::WouldAdd {
            listed: listed.clone(),
            apply: adding(),
        })))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(!app.is_waiting());
        let offer = app.offer.as_ref().expect("the box stays over the page");
        assert!(offer.said.contains("+ Reviewed-by: Rev <rev@example.org>"));
        assert!(
            offer.text().contains(
                "y adds them to the patches, running in /repo:\nb4 -n --offline-mode --no-stdin trailers -u --use-local-mbox /kept/thread.mbox b4/probe-v1@example.org"
            ),
            "{}",
            offer.text()
        );
        assert_eq!(
            said(&app),
            "y adds them to the patches · j k scroll · Esc closes"
        );

        // The box takes the keys the page under it would answer to.
        on_key(&mut app, pressed(KeyCode::Char('j')));
        assert_eq!(
            app.offer.as_ref().map(|offer| offer.top),
            Some(1),
            "j scrolls the box"
        );
        on_key(&mut app, pressed(KeyCode::Char('k')));
        assert_eq!(app.offer.as_ref().map(|offer| offer.top), Some(0));
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('q'))),
            Action::None,
            "q closes the box, not the workbench"
        );
        assert!(app.offer.is_none());

        // `y` lets b4 add them, once.
        on_key(&mut app, pressed(KeyCode::Char('T')));
        assert!(matches!(
            given.try_recv(),
            Ok(Job::Trailers { apply: false, .. })
        ));
        tx.send(answered(Ok(Collected::WouldAdd {
            listed,
            apply: adding(),
        })))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Trailers {
                    apply: true,
                    version: 1,
                    ..
                })
            ),
            "b4 is let to add them"
        );
        assert_eq!(
            app.offer
                .as_ref()
                .map(|offer| (offer.apply.is_none(), offer.said.as_str())),
            Some((true, "adding the trailers…"))
        );
        assert_eq!(said(&app), "adding the trailers…");
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty), "offered once");

        // b4 says it added them: the box says so, and the series are read again.
        tx.send(answered(Ok(Collected::Done(String::from(
            "Trailers updated.",
        )))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            app.offer.as_ref().map(|offer| offer.said.as_str()),
            Some("Trailers updated.")
        );
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::Survey {
                    revalidate: Revalidate::WhenStale,
                    ..
                })
            ),
            "what the branch says is read again, without asking the archive about a fresh copy"
        );
        assert_eq!(said(&app), "asking b4 and the archive about the series…");
        app.done();
        assert_eq!(said(&app), "j k scroll · Esc closes");

        // Why b4 refused is said in the box, and nothing is offered.
        app.offer = None;
        on_key(&mut app, pressed(KeyCode::Char('T')));
        assert!(matches!(
            given.try_recv(),
            Ok(Job::Trailers { apply: false, .. })
        ));
        tx.send(answered(Err(String::from(
            "b4/probe: is checked out in no work tree, and `b4` works on a branch where it is \
             checked out",
        ))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        let offer = app.offer.as_ref().expect("the box says why");
        assert!(
            offer
                .said
                .starts_with("b4/probe: is checked out in no work tree")
        );
        assert!(offer.apply.is_none());
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::None);
        assert!(app.offer.is_none());
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('q'))),
            Action::Quit,
            "with the box gone, q quits again"
        );
    }

    #[test]
    fn a_series_that_sent_nothing_is_not_asked_of_b4_for_trailers() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[])], None);
        on_key(&mut app, pressed(KeyCode::Char('T')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert!(app.offer.is_none());
        assert_eq!(
            app.remark.as_deref(),
            Some("b4/probe has not been sent yet: there is no review to collect trailers from")
        );
    }

    /// b4's answer about the patches of the series on `b4/probe`, as the worker brings it in.
    fn checked(result: Result<Checks, String>) -> Message {
        Message::Checked(Box::new(Checked {
            branch: String::from("b4/probe"),
            result,
        }))
    }

    /// b4's answer about the cover letter of the series on `b4/probe`, as the worker brings
    /// it in.
    fn carried(did: Letter, result: Result<&str, &str>) -> Message {
        Message::Carried(Box::new(Carried {
            branch: String::from("b4/probe"),
            did,
            result: result.map(str::to_string).map_err(str::to_string),
        }))
    }

    /// An empty repository of the test's own, where git finds none of the person's own
    /// configuration.
    fn repository() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("a repository");
        let output = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        dir
    }

    /// What git says of `args` in the repository of the test's own, as the test's own person.
    fn said_in(root: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Probe",
                "-c",
                "user.email=probe@example.org",
            ])
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("text")
    }

    /// The workbench's series, checked out in `root`, its tip a commit the repository there
    /// holds on its branch.
    fn checked_out(root: &Path) -> Series {
        said_in(
            root,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "probe: add a variable",
            ],
        );
        said_in(root, &["branch", "-q", "-M", "b4/probe"]);
        let mut held = series("b4/probe", &[1]);
        held.tip = said_in(root, &["rev-parse", "HEAD"]).trim_end().to_string();
        held.worktree = Some(root.to_path_buf());
        held
    }

    /// Where the series stands in the repository at `root`: its branch checked out there,
    /// without changes not committed, as when b4 wrote the messages out.
    fn standing_of(root: &Path, series: &Series) -> send::Standing {
        send::Standing::of(&Git::at(root).expect("the repository is found"), series)
            .expect("the branch is checked out, without changes not committed")
    }

    /// The workbench on the series, checked out in a repository of the test's own, with
    /// nothing asked of the worker.
    fn at(root: PathBuf, series: Series) -> (App, Receiver<Job>) {
        let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(root.clone(), None, None))));
        assert!(
            matches!(given.try_recv(), Ok(Job::Survey { .. })),
            "the series are asked for first"
        );
        let Mode::Bench(bench) = &mut app.mode else {
            panic!("the workbench");
        };
        bench
            .adopt(workspace(vec![series], &root.to_string_lossy()))
            .expect("the series is the one asked for");
        app.first = false;
        app.enter();
        assert!(
            matches!(given.try_recv(), Ok(Job::Review { .. })),
            "the review of what it sent is asked for"
        );
        // The survey of before and the review with it: both answered.
        app.done();
        app.done();
        (app, given)
    }

    /// What the panel over the page says of what was last done.
    fn remark(app: &App) -> Option<String> {
        app.flight.as_ref().and_then(|flight| flight.remark.clone())
    }

    #[test]
    fn the_panel_before_sending_opens_on_what_the_checker_said_and_the_page_under_it_stays() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
        let (tx, rx) = mpsc::channel();
        let line = |app: &App| {
            app.flight
                .as_ref()
                .and_then(|flight| flight.finding())
                .map(|(patch, finding)| (patch, finding.line))
        };

        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('p'))), Action::None);
        assert!(
            matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == Path::new("/repo")),
            "b4 is asked first what the checker said of the patches"
        );
        let panel = app.flight.as_ref().expect("the panel is over the page");
        assert_eq!(
            (panel.branch.as_str(), panel.tab()),
            ("b4/probe", Tab::Checks)
        );
        assert!(
            app.keys().any(|(keys, _)| *keys == "Tab"),
            "the help tells of the panel's keys"
        );
        assert!(
            !app.keys().any(|(keys, _)| *keys == "x"),
            "and of nothing under it"
        );

        // The page under it answers to nothing, and b4 is asked one thing at a time.
        on_key(&mut app, pressed(KeyCode::Char('x')));
        on_key(&mut app, pressed(KeyCode::Char('r')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert!(app.sheet.ticked.iter().all(|ticked| !*ticked));
        assert!(app.remark.is_none(), "what is said is said in the panel");
        assert_eq!(remark(&app).as_deref(), Some(BUSY));
        assert_eq!(said(&app), "checking the patches with b4…");

        // b4 could not: its words are the panel's.
        tx.send(checked(Err(String::from(
            "This branch has uncommitted changes, sorry.\n",
        ))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            remark(&app),
            None,
            "what was said of asking b4 went with its answer"
        );

        // Asked again once b4 answered: it says what the checker said, and the mark walks it.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        assert_eq!(line(&app), None, "b4 is asked again meanwhile");
        tx.send(checked(Ok(Checks::read(
            "1a2b3c4d5e6f: probe: add a variable\n  check: a.c:3: ERROR: do not use C99 // comments\n  check: a.c:5: WARNING: a blank line is due\n",
        ))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(line(&app), Some((0, Some(3))));
        on_key(&mut app, pressed(KeyCode::Char('j')));
        assert_eq!(line(&app), Some((0, Some(5))));

        // The tabs walk round; what would go out is written out as its tab is entered, once.
        on_key(&mut app, pressed(KeyCode::Tab));
        assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Cover));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(
            matches!(given.try_recv(), Ok(Job::WriteOut { dir, sign: Sign::AsConfigured, .. }) if dir == Path::new("/repo")),
            "the messages are written out as the tab is entered"
        );
        on_key(&mut app, pressed(KeyCode::BackTab));
        on_key(&mut app, pressed(KeyCode::BackTab));
        assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Checks));
        on_key(&mut app, pressed(KeyCode::BackTab));
        assert_eq!(
            app.flight.as_ref().map(Flight::tab),
            Some(Tab::Send),
            "a walk round"
        );
        assert_eq!(
            given.try_recv(),
            Err(TryRecvError::Empty),
            "b4 is writing already"
        );

        // The panel goes with p, with q and with Esc; then q quits again.
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(app.flight.is_none());
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::Quit);
    }

    #[test]
    fn the_cover_letter_is_collected_into_by_b4_and_taken_as_marked_once_b4_is_free() {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
        let (tx, rx) = mpsc::channel();
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Cover));

        // b4 is asked one thing at a time: while it checks, the letter waits.
        on_key(&mut app, pressed(KeyCode::Char('c')));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(remark(&app).as_deref(), Some(BUSY));
        tx.send(checked(Ok(Checks::default())))
            .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));

        // Nothing to write while every recipient is kept.
        on_key(&mut app, pressed(KeyCode::Enter));
        assert_eq!(
            remark(&app).as_deref(),
            Some("every recipient is kept: the letter is as it goes out.")
        );

        // b4 collects into the letter, rewriting it: what it says stays, and the series is
        // read again.
        on_key(&mut app, pressed(KeyCode::Char('c')));
        assert!(
            matches!(given.try_recv(), Ok(Job::Cover { did: Letter::Collect, dir, .. }) if dir == Path::new("/repo"))
        );
        assert!(
            app.waits_for_b4(),
            "b4 rewrites the commits: it is not to be cut short"
        );
        on_key(&mut app, pressed(KeyCode::Enter));
        assert_eq!(
            given.try_recv(),
            Err(TryRecvError::Empty),
            "one thing at a time"
        );
        assert_eq!(remark(&app).as_deref(), Some(BUSY));
        tx.send(carried(
            Letter::Collect,
            Ok("+ To: Series List <series@example.org>"),
        ))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(!app.waits_for_b4());
        assert!(
            matches!(given.try_recv(), Ok(Job::Survey { .. })),
            "what the branch says is read again"
        );

        // The letter as b4 left it is what the tab shows.
        let mut lettered = series("b4/probe", &[1]);
        lettered.cover.lines.extend([
            String::new(),
            String::from("To: Alice <alice@example.org>"),
            String::from("Cc: Series List <series@example.org>"),
        ]);
        let reads = vec![Read {
            branch: String::from("b4/probe"),
            tip: lettered.tip.clone(),
            version: 1,
            result: Ok(review("b4/probe", 1, None)),
        }];
        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(vec![lettered], "/repo"),
            reads,
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(
            app.flight.as_ref().map(Flight::kept),
            Some([true, true].as_slice())
        );

        // Dropped by the mark, the letter is taken as marked.
        on_key(&mut app, pressed(KeyCode::Char(' ')));
        assert_eq!(
            app.flight.as_ref().map(Flight::kept),
            Some([false, true].as_slice())
        );
        on_key(&mut app, pressed(KeyCode::Enter));
        assert!(
            matches!(given.try_recv(), Ok(Job::Cover { did: Letter::Write, kept, dir, .. }) if kept == [false, true] && dir == Path::new("/repo"))
        );
        tx.send(carried(Letter::Write, Ok("Cover letter updated.")))
            .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(matches!(given.try_recv(), Ok(Job::Survey { .. })));
        assert_eq!(
            remark(&app).as_deref(),
            Some("the cover letter is written as marked. b4 said:\nCover letter updated.")
        );

        // b4 refusing is its own words in the panel, and nothing is read again.
        app.done();
        on_key(&mut app, pressed(KeyCode::Char('c')));
        assert!(matches!(
            given.try_recv(),
            Ok(Job::Cover {
                did: Letter::Collect,
                ..
            })
        ),);
        let refused = "`b4 prep --auto-to-cc` in /repo: exited with status 1: CRITICAL: no";
        tx.send(carried(Letter::Collect, Err(refused)))
            .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(remark(&app).as_deref(), Some(refused));
        assert!(!app.waits_for_b4());

        // The panel goes with the series.
        tx.send(Message::Surveyed(Box::new(Ok((
            workspace(Vec::new(), "/repo"),
            Vec::new(),
        )))))
        .expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(app.flight.is_none(), "the panel goes with the series");
    }

    #[test]
    fn nothing_is_sent_unseen_and_then_only_what_is_marked_under_a_second_yes() {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let series = checked_out(&root);
        let held = series.clone();
        let (mut app, given) = at(root.clone(), series);
        let (tx, rx) = mpsc::channel();
        let wrote = |result: Result<Written, &str>| {
            Message::Wrote(Box::new(Wrote {
                branch: String::from("b4/probe"),
                answer: match result {
                    Ok(written) => Ok((standing_of(&root, &held), written)),
                    Err(why) => Err(why.to_string()),
                },
            }))
        };

        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == root));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root));

        // While b4 is asked of, nothing more is asked of it; and unseen, nothing is sent.
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert_eq!(remark(&app).as_deref(), Some(BUSY));

        // b4 would not sign: what was written out stands for nothing, and S has b4 not sign.
        tx.send(checked(Ok(Checks::default())))
            .expect("the answer arrives");
        tx.send(wrote(Err(
            "`b4 send -o …` in /repo: exited with status 1: CRITICAL: Error signing",
        )))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none()),
            "unseen"
        );
        assert!(
            remark(&app)
                .as_deref()
                .is_some_and(|why| why.starts_with("b4 has not written the messages out"))
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('S'))), Action::None);
        assert!(
            matches!(
                given.try_recv(),
                Ok(Job::WriteOut {
                    sign: Sign::Not,
                    ..
                })
            ),
            "written out again, unsigned"
        );
        let message = Whole {
            of: Outgoing {
                name: String::from("0001-probe-add-a-variable.eml"),
                subject: String::from("[PATCH] probe: add a variable"),
                to: vec![String::from("List <list@example.org>")],
                cc: Vec::new(),
            },
            text: String::from("From: Probe <probe@example.org>\n\nnothing"),
        };
        tx.send(wrote(Ok(Written {
            messages: vec![message],
        })))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));

        // What would go out is looked over: sending is asked, to you alone under the mark.
        on_key(&mut app, pressed(KeyCode::Char('s')));
        let panel = app.flight.as_ref().expect("the panel");
        assert_eq!(
            panel.command_under_the_mark().as_deref(),
            Some("b4 send --reflect --no-sign")
        );
        assert!(
            panel
                .confirm
                .as_ref()
                .is_some_and(|confirm| confirm.whom == Whom::Myself)
        );
        // One yes sends nothing, and nor does anything but a second yes.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('y'))), Action::None);
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('n'))), Action::None);
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none())
        );

        // Under the second yes, what is under the mark runs before the person — and, sending
        // mail, only there.
        on_key(&mut app, pressed(KeyCode::Char('s')));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        on_key(&mut app, pressed(KeyCode::Tab));
        let Action::Before(before) = on_key(&mut app, pressed(KeyCode::Char('y'))) else {
            panic!("the second yes sends what is under the mark");
        };
        assert!(before.sends);
        assert_eq!(before.step.argv, ["b4", "send", "--no-sign"]);
        assert_eq!(before.step.cwd, root);
        assert_eq!(before.step.risk, Risk::Send);
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none())
        );

        // b4 ended with anything but 0: its words are the panel's; the branch is read again
        // all the same.
        let again = Before {
            step: before.step.clone(),
            env: before.env.clone(),
            sends: true,
        };
        app.came_back(before, Ok(Some(1)));
        let why = format!(
            "`b4 send --no-sign` in {} ended with status 1",
            root.display()
        );
        assert_eq!(remark(&app).as_deref(), Some(why.as_str()));
        assert!(matches!(given.try_recv(), Ok(Job::Survey { .. })));

        app.done();
        app.after = Some(After::Sent { whom: Whom::Myself });
        app.came_back(again, Ok(Some(0)));
        assert_eq!(
            remark(&app).as_deref(),
            Some("b4 sent the series to you alone.")
        );
        assert!(
            matches!(given.try_recv(), Ok(Job::Survey { .. })),
            "b4 tagged what it sent: read again"
        );
    }

    #[test]
    fn what_was_looked_over_goes_out_for_the_series_it_was_written_out_for_and_for_no_other() {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let series = checked_out(&root);
        let held = series.clone();
        let (mut app, given) = at(root.clone(), series);
        let (tx, rx) = mpsc::channel();
        let wrote = |stood: &send::Standing| {
            Message::Wrote(Box::new(Wrote {
                branch: String::from("b4/probe"),
                answer: Ok((
                    stood.clone(),
                    Written {
                        messages: vec![Whole {
                            of: Outgoing {
                                name: String::from("0001-probe-add-a-variable.eml"),
                                subject: String::from("[PATCH] probe: add a variable"),
                                to: vec![String::from("List <list@example.org>")],
                                cc: Vec::new(),
                            },
                            text: String::from("From: Probe <probe@example.org>\n\nnothing"),
                        }],
                    },
                )),
            }))
        };
        let amend = |subject: &str| {
            said_in(
                &root,
                &["commit", "-q", "--allow-empty", "--amend", "-m", subject],
            );
        };
        let standing_now = || standing_of(&root, &held);
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(matches!(given.try_recv(), Ok(Job::WriteOut { .. })));

        // b4 answers of the patches while the messages are still to be written: that job is
        // out still, and the session waits for it.
        tx.send(checked(Ok(Checks::default())))
            .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(app.waits_for_b4(), "b4 is still writing the messages out");
        assert!(
            app.busy()
                .is_some_and(|what| what.starts_with("having b4 write the messages out")),
            "{}",
            app.busy().unwrap_or_default()
        );

        // b4 wrote them out for the series as the repository holds it. It is changed
        // meanwhile, as another terminal would: what was looked over is not what would go
        // out, so it is written out again, and nothing is asked.
        tx.send(wrote(&standing_now())).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(!app.waits_for_b4(), "b4 is done writing");
        amend("probe: add a variable, again");
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none()),
            "nothing is asked"
        );
        assert_eq!(
            remark(&app).as_deref(),
            Some(
                "the series changed since b4 wrote the messages out: they are written out \
                 again before anything is asked."
            )
        );
        assert!(
            matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root),
            "written out again"
        );

        // Written out for the series as it is, though the page was told of no change: asked,
        // and one yes noted. The series changing while the box is up is answered the same
        // way on the second.
        tx.send(wrote(&standing_now())).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_some()),
            "asked"
        );
        on_key(&mut app, pressed(KeyCode::Char('y')));
        amend("probe: add a variable, once more");
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('y'))), Action::None);
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none() && !panel.is_written_out()),
            "the box is gone, and nothing was sent"
        );
        assert!(
            remark(&app).is_some_and(|why| why.starts_with("the series changed since")),
            "{}",
            remark(&app).unwrap_or_default()
        );
        assert!(
            matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root),
            "written out again"
        );

        // With the series as it was written out for, the second yes has b4 send from the
        // terminal.
        tx.send(wrote(&standing_now())).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        let Action::Before(before) = on_key(&mut app, pressed(KeyCode::Char('y'))) else {
            panic!("the second yes sends what is under the mark");
        };
        assert!(before.sends);
        assert_eq!(before.step.argv, ["b4", "send", "--reflect"]);
    }

    #[test]
    fn nothing_goes_out_of_a_work_tree_checked_out_to_another_branch_or_to_none_since_b4_wrote_out()
    {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let series = checked_out(&root);
        let held = series.clone();
        // Another branch, with a series of its own on it: b4 sends whichever branch the work
        // tree has checked out.
        said_in(&root, &["checkout", "-q", "-b", "b4/another"]);
        said_in(
            &root,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "probe: another series",
            ],
        );
        said_in(&root, &["checkout", "-q", "b4/probe"]);
        let (mut app, given) = at(root.clone(), series);
        let (tx, rx) = mpsc::channel();
        let wrote = || {
            Message::Wrote(Box::new(Wrote {
                branch: String::from("b4/probe"),
                answer: Ok((
                    standing_of(&root, &held),
                    Written {
                        messages: Vec::new(),
                    },
                )),
            }))
        };
        // Whether b4 is asked to write the messages out again, past whatever else it is asked.
        fn written_out_again(given: &Receiver<Job>, root: &Path) -> bool {
            loop {
                match given.try_recv() {
                    Ok(Job::WriteOut { dir, .. }) => break dir == root,
                    Ok(_) => {}
                    Err(_) => break false,
                }
            }
        }
        fn panel(app: &App) -> &Flight {
            app.flight.as_ref().expect("the panel")
        }
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(written_out_again(&given, &root));
        tx.send(checked(Ok(Checks::default())))
            .expect("the answer arrives");
        tx.send(wrote()).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(panel(&app).is_written_out());

        // The work tree is switched to the other branch, cleanly as from another terminal:
        // the branch stands so still and nothing is uncommitted, and what was looked over is
        // not what would go out.
        said_in(&root, &["checkout", "-q", "b4/another"]);
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert!(panel(&app).confirm.is_none(), "nothing is asked");
        assert_eq!(
            remark(&app).as_deref(),
            Some(
                "the work tree has `b4/another` checked out since b4 wrote the messages out, and not `b4/probe`: they are written out again before anything is asked."
            )
        );
        assert!(written_out_again(&given, &root), "written out again");

        // Back on the branch, written out and asked: detached at the very commit of the branch
        // while the box is up, the second yes sends nothing.
        said_in(&root, &["checkout", "-q", "b4/probe"]);
        tx.send(wrote()).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert!(panel(&app).confirm.is_some(), "asked");
        on_key(&mut app, pressed(KeyCode::Char('y')));
        said_in(&root, &["checkout", "-q", "--detach"]);
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('y'))), Action::None);
        assert!(
            panel(&app).confirm.is_none() && !panel(&app).is_written_out(),
            "the box is gone, and nothing was sent"
        );
        assert_eq!(
            remark(&app).as_deref(),
            Some(
                "the work tree has no branch checked out since b4 wrote the messages out: HEAD is detached: they are written out again before anything is asked."
            )
        );
        assert!(written_out_again(&given, &root), "written out again");

        // The series taken in again with the work tree on the other branch: what was written
        // out stands for nothing, and is asked for again where the tab is entered.
        said_in(&root, &["checkout", "-q", "b4/probe"]);
        tx.send(wrote()).expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(panel(&app).is_written_out());
        said_in(&root, &["checkout", "-q", "b4/another"]);
        let surveyed = || {
            Message::Surveyed(Box::new(Ok((
                workspace(vec![held.clone()], &root.to_string_lossy()),
                Vec::new(),
            ))))
        };
        tx.send(surveyed()).expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(
            !panel(&app).is_written_out(),
            "what was written out stands for nothing"
        );
        said_in(&root, &["checkout", "-q", "b4/probe"]);
        tx.send(surveyed()).expect("the series arrive");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        assert!(
            !panel(&app).is_written_out(),
            "and is not written out again unasked"
        );
        on_key(&mut app, pressed(KeyCode::BackTab));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(
            written_out_again(&given, &root),
            "asked for again where the tab is entered"
        );
    }

    #[test]
    fn a_finding_that_cannot_be_stopped_at_changes_nothing_and_says_why() {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let (mut app, given) = at(root.clone(), checked_out(&root));
        let (tx, rx) = mpsc::channel();
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        tx.send(checked(Ok(Checks::read(
            "1a2b3c4d5e6f: probe: add a variable\n  check: a.c:3: ERROR: do not use C99 // comments\n",
        ))))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));

        assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
        assert_eq!(
            remark(&app).as_deref(),
            Some("b4/probe: has no patch number 0")
        );
        assert!(app.after.is_none());

        // b4 is asked of: the patch waits.
        on_key(&mut app, pressed(KeyCode::Char('r')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
        assert_eq!(remark(&app).as_deref(), Some(BUSY));
    }

    #[test]
    fn the_cover_letter_is_opened_in_the_editor_before_the_person_and_the_series_read_after() {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let (mut app, given) = at(root.clone(), checked_out(&root));
        on_key(&mut app, pressed(KeyCode::Char('p')));
        assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
        on_key(&mut app, pressed(KeyCode::Tab));

        // b4 is asked of: the editor waits.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('e'))), Action::None);
        assert_eq!(remark(&app).as_deref(), Some(BUSY));
        app.done();
        let Action::Before(before) = on_key(&mut app, pressed(KeyCode::Char('e'))) else {
            panic!("the editor opens")
        };
        assert!(!before.sends);
        assert_eq!(before.step.argv, ["b4", "prep", "--edit-cover"]);
        assert_eq!(before.step.cwd, root);
        assert_eq!(
            before.step.env.get("GIT_CONFIG_KEY_0").map(String::as_str),
            Some("core.editor")
        );

        // However the editor ended, what the letter is now is read again.
        let again = Before {
            env: before.env.clone(),
            ..before.clone()
        };
        app.came_back(before, Ok(Some(1)));
        assert!(matches!(given.try_recv(), Ok(Job::Survey { .. })));
        assert!(app.after.is_none());
        assert!(
            remark(&app)
                .as_deref()
                .is_some_and(|why| why.ends_with("ended with status 1"))
        );

        app.done();
        app.after = Some(After::Letter);
        app.came_back(again, Ok(Some(0)));
        assert_eq!(
            remark(&app).as_deref(),
            Some("the cover letter is as the editor left it.")
        );
    }
}
