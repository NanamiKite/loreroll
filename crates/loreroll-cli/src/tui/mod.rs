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
use std::time::{Duration, Instant};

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
use ratatui::style::{Color, Modifier, Style, Stylize};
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

/// How long a box that asks whether anything goes out is given to be read before a key is
/// answered: what was typed ahead of it may still be on its way, and a yes is to answer
/// what is seen, and not what was typed before it was.
const LOOK_FIRST: Duration = Duration::from_millis(400);

thread_local! {
    /// Whether this is the thread the terminal was taken on. Only that one gives it back.
    static ON_STAGE: Cell<bool> = const { Cell::new(false) };
}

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
    // Whether the box that asks whether anything goes out came anew — it is to be read first
    // once drawn —, and until when it is left alone.
    let mut asking = false;
    let mut look_first_until = None;
    loop {
        let waiting = app.is_waiting();
        let drawn = terminal.draw(|frame| draw(frame, app));
        // A key that brought another mode ended the answering of what was read with it, and
        // the mode is drawn before a key more is answered: none answers to a screen the reader
        // has not seen. Of a box that asks, what was typed ahead is dropped once it is drawn,
        // and what comes in the next moment with it — it may have been on its way: a yes is
        // said to what is seen.
        if asking {
            keys.drop_typed_ahead();
            look_first_until = Some(Instant::now() + LOOK_FIRST);
            asking = false;
        }
        let came = keys.came(if waiting { POLL } else { IDLE_POLL });
        // What could not be drawn on a terminal that went is no failure to tell of.
        if !matches!(came, Came::Gone) {
            drawn?;
        }
        // The session ends as on a hang-up when the terminal goes: it is one, and no signal
        // says so.
        let ended = match came {
            Came::Gone => Some(Outcome::Signal(SIGHUP)),
            Came::Said => match answered(app, keys, &mut look_first_until)? {
                Turn::Ended(outcome) => Some(outcome),
                Turn::Runs(before) => {
                    before_the_person(terminal, keys, app, before)?;
                    None
                }
                Turn::Drawn { asking: asks } => {
                    asking = asks;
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

/// Answers what crossterm reads of the terminal until a key brings another mode, or nothing
/// is left: one read holds many keys, a paste. While `look_first_until` no key is answered,
/// what was typed ahead of the page being dropped — and a key that comes meanwhile keeps it
/// so, as a key held does. What comes back is what the keys came to: nothing the loop has to
/// see to, the session ending — on a key, or on the terminal going —, or a step to run
/// before the person first.
fn answered(
    app: &mut App,
    keys: &Keys,
    look_first_until: &mut Option<Instant>,
) -> Result<Turn, Failure> {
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
        // A key read while the box is given to be read first is dropped with what was typed
        // ahead of it: it may have been on its way then. One that keeps coming is held, and
        // the box is read for as long as it comes.
        if let Some(until) = *look_first_until
            && Instant::now() < until
        {
            *look_first_until = Some(Instant::now() + LOOK_FIRST);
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
        let now = app.input();
        if now != was {
            return Ok(Turn::Drawn {
                asking: now.asks_anew(was),
            });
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
    /// A key brought another mode, and the page is to be drawn for it first. `asking`: that
    /// mode asks whether anything goes out — the box was entered, or came to its second yes
    /// —, and is to be read before a key of its own is answered.
    Drawn {
        asking: bool,
    },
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
    // What was typed ahead of the step was typed to the page: dropped here, it is neither
    // the step's nor the page's once the page is back.
    keys.drop_typed_ahead();
    WITH_THE_PERSON.store(true, Ordering::Relaxed);
    // The step reads what the person answers where the keys come from: the terminal, and not
    // the program's own standard input, which a shell may have sent elsewhere.
    let stdin = match &keys.tty {
        Some(tty) => Stdio::from(tty.try_clone()?),
        None => Stdio::inherit(),
    };
    let answer = match &before.hand {
        Hand::Editor => action::in_person(&before.step, &before.env, stdin),
        Hand::Send { branch } => {
            let mut said = io::stdout().lock();
            let _ = writeln!(
                said,
                "\nloreroll hands {branch} over to b4, which runs:\n  {}\nb4 is asking below · Ctrl-C belongs to b4",
                before.step.shown()
            );
            let _ = said.flush();
            drop(said);
            // What is typed ahead is no answer to the question b4 asks: what the terminal
            // holds of it is dropped, and b4 reads what is said from here on.
            keys.drop_what_came();
            if let Err(why) = stands_still(app) {
                let mut said = io::stdout().lock();
                let _ = writeln!(said, "loreroll sends nothing: {why}");
                let _ = said.flush();
                drop(said);
                app.after = None;
                WITH_THE_PERSON.store(false, Ordering::Relaxed);
                return back_on_the_page(terminal, keys);
            }
            action::send(&before.step, &before.env, stdin)
        }
    };
    WITH_THE_PERSON.store(false, Ordering::Relaxed);
    app.came_back(before, answer);
    back_on_the_page(terminal, keys)
}

/// Looks, where b4 is to be started, once more that what was looked over stands for the
/// series as the repository holds it now. `Err` says why nothing is sent, and has the
/// messages written out again.
fn stands_still(app: &mut App) -> Result<(), String> {
    let stood = app.stands();
    if let Err(why) = &stood {
        app.write_out_again(why.clone());
    }
    stood
}

/// Takes the terminal back for the page once what ran before the person ended: the screen
/// was that one's, and the page is drawn whole.
fn back_on_the_page(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    keys: &Keys,
) -> Result<(), Failure> {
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

    /// Waits for the terminal for at most `wait`. Keys crossterm read of it already, and no
    /// mode answered yet — those left over when another mode was drawn first — are said at
    /// once.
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
        // Asks the terminal for at most `wait`: what came of it, or nothing when the wait
        // could not be sat out.
        let mut asked = |wait: Duration| -> Option<PollFlags> {
            let Ok(until) = Timespec::try_from(wait) else {
                return None;
            };
            if let Err(error) = poll(&mut terminal, Some(&until)) {
                // Interrupted, the terminal is asked again on the next turn. Anything else
                // would come back at once for as long as asked: the turn is waited out instead.
                if error.kind() != io::ErrorKind::Interrupted {
                    thread::sleep(wait);
                }
                return None;
            }
            Some(terminal[0].revents())
        };
        // Whether the terminal was had wake its waiters again already in this turn.
        let mut told_anew = false;
        for wait in [Duration::ZERO, wait] {
            let Some(came) = asked(wait) else {
                continue;
            };
            if came.intersects(gone) {
                return Came::Gone;
            }
            if Self::queued() {
                return Came::Said;
            }
            if !came.contains(PollFlags::IN) {
                continue;
            }
            // Readable, and crossterm told nothing of it. crossterm waits on epoll, which of
            // a terminal is told of keys by the wake its line discipline gives as it takes
            // them — before it has made them readable. An epoll asked in the moment between
            // the two looks once more, finds nothing, and is told nothing more: the key is
            // there, and epoll sees no key until another comes, while the terminal goes on
            // saying it has one. That moment is this program's own, asking epoll as often
            // as it draws, so the terminal is had wake its waiters again: its termios set as
            // it is does that, and nothing else.
            if told_anew {
                // Asked once more and still nothing: asking the two without end would go
                // round without end, and the turn is waited out instead.
                thread::sleep(wait);
                return Came::Nothing;
            }
            self.tell_anew();
            told_anew = true;
            if Self::queued() {
                return Came::Said;
            }
        }
        Came::Nothing
    }

    /// Whether crossterm holds keys of the terminal that no mode answered yet.
    fn queued() -> bool {
        event::poll(Duration::ZERO).unwrap_or(false)
    }

    /// The terminal the keys come from.
    fn terminal(&self) -> rustix::fd::BorrowedFd<'_> {
        match &self.tty {
            Some(tty) => rustix::fd::AsFd::as_fd(tty),
            None => rustix::stdio::stdin(),
        }
    }

    /// Has the terminal wake whoever waits on it, as a key coming does: its termios set as
    /// it is. Set now, and not flushed — a flush would take the very keys it is about.
    fn tell_anew(&self) {
        if let Ok(as_it_is) = rustix::termios::tcgetattr(self.terminal()) {
            let _ = rustix::termios::tcsetattr(
                self.terminal(),
                rustix::termios::OptionalActions::Now,
                &as_it_is,
            );
        }
    }

    /// Whether the terminal went away.
    fn gone(&self) -> bool {
        matches!(self.came(Duration::ZERO), Came::Gone)
    }

    /// Drops the keys read of the terminal and not answered yet: those typed ahead of what
    /// the page shows now. What could not be read of a terminal that went is not read.
    fn drop_typed_ahead(&self) {
        while !self.gone() && event::poll(Duration::ZERO).unwrap_or(false) && event::read().is_ok()
        {
        }
    }

    /// Drops what the terminal holds that was not read yet: typed ahead of what comes to have
    /// the terminal, it is no answer to it.
    fn drop_what_came(&self) {
        let _ = rustix::termios::tcflush(self.terminal(), rustix::termios::QueueSelector::IFlush);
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
                    let preview = send::preview(&git, &series, sign)?;
                    let mut messages = Vec::with_capacity(preview.messages().len());
                    for (at, of) in preview.messages().iter().enumerate() {
                        messages.push(Whole {
                            of: of.clone(),
                            text: preview.text(at).map_err(in_words)?.unwrap_or_default(),
                        });
                    }
                    Ok::<_, Refusal>((preview.stood().clone(), Written { messages }))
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

/// The commands of a mode, shown over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Palette {
    /// Which command is under the mark, among those listed.
    mark: usize,
    /// How far the list is scrolled, in lines.
    top: u16,
}

/// A key of the mode under the commands shown, as they list it: with whether it can be run
/// from there.
#[derive(Clone)]
struct Command {
    binding: Binding,
    ready: Ready,
}

/// Whether a command can be run from the commands shown, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ready {
    /// It runs from there as its key would.
    Now,
    /// Its key is answered by what is under, and not from here.
    ByKeyAlone,
    /// Nothing comes of it now, for the reason said.
    Not(String),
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
    /// The commands of what is shown, over it, when they are shown.
    palette: Option<Palette>,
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
            palette: None,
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

    /// What answers the keys now: the commands shown over everything, else what is under
    /// them. While they are shown no key goes on to what is under them — a box asking
    /// whether anything goes out included: the keys answered are theirs alone.
    fn input(&self) -> Input {
        if self.palette.is_some() {
            Input::Palette
        } else {
            self.under()
        }
    }

    /// What is under the commands shown, or the page when none are. From it come the keys
    /// answered, what the action bar says of them and what the commands say of them.
    fn under(&self) -> Input {
        if self.offer.is_some() {
            return Input::Trailers;
        }
        if let Some(flight) = &self.flight {
            if let Some(confirm) = &flight.confirm {
                return Input::Confirm {
                    again: confirm.again,
                    whom: confirm.whom,
                };
            }
            if flight.is_opened() {
                return Input::Message;
            }
            return Input::Panel { tab: flight.tab() };
        }
        Input::Page
    }

    /// The keys of what is under the commands shown — the keys it answers, that the action
    /// bar and the commands say — in the order they are said.
    fn bindings(&self) -> Vec<Binding> {
        match self.under() {
            Input::Page => page_keys(self.is_bench(), self.is_archived()),
            Input::Panel { tab } => panel_keys(tab),
            Input::Message => message_keys(),
            Input::Confirm { again, whom } => confirm_keys(again, whom),
            Input::Trailers => trailer_keys(
                self.offer
                    .as_ref()
                    .is_some_and(|offer| offer.apply.is_some()),
            ),
            Input::Palette => Vec::new(),
        }
    }

    /// The keys that answer now: the commands' own while they are shown, else those of what
    /// is under them.
    fn keys(&self) -> Vec<Binding> {
        if self.palette.is_some() {
            palette_keys()
        } else {
            self.bindings()
        }
    }

    /// The commands of the mode under those shown: those that can be run from it, each with
    /// what it does, then those that cannot, each with why — what is possible is read before
    /// what is not. Both are in the order the mode lists them.
    fn commands(&self) -> Vec<Command> {
        let mut commands: Vec<Command> = self
            .bindings()
            .into_iter()
            .map(|binding| {
                let ready = if binding.by_key_alone {
                    Ready::ByKeyAlone
                } else {
                    match (binding.ready)(self, binding.first()) {
                        Ok(()) => Ready::Now,
                        Err(why) => Ready::Not(why),
                    }
                };
                Command { binding, ready }
            })
            .collect();
        commands.sort_by_key(|command| matches!(command.ready, Ready::Not(_)));
        commands
    }

    /// The command under the mark of the commands shown.
    fn command_under_the_mark(&self) -> Option<Command> {
        self.commands().get(self.palette.as_ref()?.mark).cloned()
    }

    /// Moves the mark to the next command, or the one before it.
    fn step_command(&mut self, by: i32) {
        let count = self.commands().len() as i32;
        let Some(palette) = &mut self.palette else {
            return;
        };
        if count > 0 {
            palette.mark = (palette.mark as i32 + by).clamp(0, count - 1) as usize;
        }
    }

    /// Does the command under the mark as its key would, and closes the commands. What cannot
    /// be run from there is not run.
    fn run_command(&mut self) -> Action {
        let Some(command) = self.command_under_the_mark() else {
            return Action::None;
        };
        if command.ready != Ready::Now {
            return Action::None;
        }
        self.palette = None;
        (command.binding.act)(self, command.binding.first())
    }

    /// Whether b4 can be asked of: one thing at a time, and what is asked of it now is
    /// answered first. `Err` says so.
    fn idle(&self) -> Result<(), String> {
        if self.out.is_empty() {
            Ok(())
        } else {
            Err(String::from(BUSY))
        }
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

    /// The comment under the mark of the column, when the page shows one whose comments can
    /// be ticked.
    fn comment_under_the_mark(&self) -> Option<usize> {
        self.sheet.review_of?;
        let Phase::Showing { view, .. } = &self.phase else {
            return None;
        };
        view.rows()[view.cursor()].comment()
    }

    /// Ticks the comment under the mark as seen to, or unticks it, and says which.
    fn tick(&mut self) {
        let (Phase::Showing { thread, .. }, Some(version)) = (&self.phase, self.sheet.review_of)
        else {
            return;
        };
        let Some(comment) = self.comment_under_the_mark() else {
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

    /// Whether the worker can be asked again: it is busy with nothing. `Err` says what it is
    /// busy with.
    fn refreshable(&self) -> Result<(), String> {
        match self.busy() {
            Some(what) => Err(format!("{what} wait for its answer")),
            None => Ok(()),
        }
    }

    /// What is asked of b4 about the trailers of the review the page shows: of which version,
    /// and from which thread. `Err` says why nothing is.
    fn trailers_asked(&self) -> Result<(u32, LoreLocator), String> {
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
    fn ask_trailers(&mut self) {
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

    /// Whether the panel can be stood over the page: b4 is asked of it first, one thing at a
    /// time. `Err` says why not.
    fn panel_opens(&self) -> Result<(), String> {
        self.idle()?;
        self.held()
            .map(|_| ())
            .ok_or_else(|| String::from("no series is shown"))
    }

    /// Stands the panel over the page: what is done about the series shown before it is
    /// sent. b4 is asked first what the checker said of the patches.
    fn fly(&mut self) {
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

    /// Whether b4 can be asked to do `did` with the cover letter of the series shown; `Err`
    /// says why not.
    fn letter_askable(&self, did: Letter) -> Result<(), String> {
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
    fn with_the_letter(&mut self, did: Letter) {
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
        if let Some(flight) = &mut self.flight {
            flight.toggle_sign();
        }
        self.write_out();
    }

    /// Whether the messages b4 wrote out stand for the series shown as the repository holds it
    /// now, as what says so of a send from the command line: the series at the same commit, in
    /// the work tree with it checked out still, without changes not committed. `Err` says why
    /// not, or why it could not be told.
    fn stands(&self) -> Result<(), String> {
        let (dir, _) = self
            .held()
            .ok_or_else(|| String::from("no series is held to send"))?;
        let flight = self
            .flight
            .as_ref()
            .ok_or_else(|| String::from("no series is held to send"))?;
        flight.stands(&Git::at(&dir).map_err(|error| error.to_string())?)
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

    /// Whether sending can be asked about: b4 wrote the messages out, and is asked of nothing
    /// else. Nothing is sent that was not written out and looked over first. `Err` says why
    /// not.
    fn send_askable(&self) -> Result<(), String> {
        self.idle()?;
        if self.flight.as_ref().is_some_and(Flight::is_written_out) {
            Ok(())
        } else {
            Err(String::from(
                "b4 has not written the messages out, and nothing is sent unseen: r asks b4 again.",
            ))
        }
    }

    /// Asks, over the tab, whether what would go out goes out.
    fn ask_to_send(&mut self) {
        let Some((_, series, sign)) = self.held().and_then(|(dir, series)| {
            self.flight
                .as_ref()
                .map(|flight| (dir, series, flight.sign()))
        }) else {
            return;
        };
        // The messages were looked over for one series, and go out for it alone: one the
        // repository holds otherwise now has them written out again first.
        if let Err(why) = self.stands() {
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

    /// Whether the finding under the mark can be opened in the editor; `Err` says why not.
    fn finding_openable(&self) -> Result<(), String> {
        self.idle()?;
        self.flight
            .as_ref()
            .and_then(Flight::finding)
            .map(|_| ())
            .ok_or_else(|| String::from("no finding is under the mark"))
    }

    /// Whether there is a recipient under the mark of the cover letter, to keep or to drop;
    /// `Err` says why not.
    fn recipient_under_the_mark(&self) -> Result<bool, String> {
        self.flight
            .as_ref()
            .and_then(Flight::recipient_under_the_mark)
            .ok_or_else(|| String::from("no recipient is under the mark"))
    }

    /// Whether the message under the mark is there to be shown as b4 wrote it; `Err` says
    /// what b4 is at, or why there is none.
    fn message_openable(&self) -> Result<(), String> {
        self.flight
            .as_ref()
            .ok_or_else(|| String::from("the panel is not up"))?
            .message_openable()
    }

    /// Opens the finding under the mark in the editor, at its line. The patch is stopped at
    /// first, as the checker saw it; what the editor changes in it is folded in once the editor
    /// is done.
    fn fix_finding(&mut self) -> Action {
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
                    hand: Hand::Editor,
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
        let Some((dir, series)) = self.held() else {
            return Action::None;
        };
        match letter_opened(&dir, &series) {
            Ok((step, env)) => {
                self.after = Some(After::Letter);
                Action::Before(Before {
                    step,
                    env,
                    hand: Hand::Editor,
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
    /// Who has the terminal, and for what.
    hand: Hand,
}

/// Who the terminal is handed to before the page is shown again.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hand {
    /// An editor, on a patch or on the cover letter.
    Editor,
    /// b4, to send the series on `branch`: it asks once more itself, and what it sends
    /// cannot be taken back.
    Send { branch: String },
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

/// What answers the keys now. The keys answered, what the action bar says of them and what
/// the commands shown say of them all come from one place for each of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    /// The page, with nothing over it.
    Page,
    /// The panel before sending, on one of its tabs.
    Panel { tab: Tab },
    /// A message as b4 wrote it, over the panel.
    Message,
    /// The box that asks whether anything goes out: for `whom`, and `again` once yes was
    /// said already.
    Confirm { again: bool, whom: Whom },
    /// The box of the trailers the review collected.
    Trailers,
    /// The commands of what is under them, over anything: the mark walks them, Enter does
    /// what is under it, and no key goes on to what is under them.
    Palette,
}

impl Input {
    /// Whether the box asking whether anything goes out came to ask afresh on the way from
    /// `was`: entered, or come to its second yes. A mark moved in it is no new question, and
    /// the commands closing back onto it are not: it asked before they came.
    fn asks_anew(self, was: Self) -> bool {
        let second_yes = |input: Self| matches!(input, Self::Confirm { again: true, .. });
        match (was, self) {
            (Self::Palette, _) => false,
            (Self::Confirm { .. }, Self::Confirm { .. }) => !second_yes(was) && second_yes(self),
            (_, Self::Confirm { .. }) => true,
            _ => false,
        }
    }

    /// How the action bar is written: as a warning where one more yes sends to everyone; to
    /// be read where the box asks whether anything goes out; as the page's own elsewhere.
    fn bar_style(self) -> Style {
        if matches!(
            self,
            Self::Confirm {
                again: true,
                whom: Whom::Everyone
            }
        ) {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else if matches!(self, Self::Confirm { .. }) {
            Style::new()
        } else {
            Style::new().add_modifier(Modifier::DIM)
        }
    }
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
    // A key is looked into after the last remark, which says no more; asking for the
    // commands is not such a key.
    if app.palette.is_none() && app.under() == Input::Page && key.code != KeyCode::Char('?') {
        app.remark = None;
    }
    let Some(binding) = app
        .keys()
        .into_iter()
        .find(|binding| binding.answers(key.code))
    else {
        return Action::None;
    };
    // What cannot be done now says why, as the commands shown say of it.
    match (binding.ready)(app, key.code) {
        Ok(()) => (binding.act)(app, key.code),
        Err(why) => {
            app.says(why);
            Action::None
        }
    }
}

/// What a key does in a mode: how the commands name it and what they say it does, how the
/// action bar names it, whether it can be answered now, and what it does.
#[derive(Clone, Copy)]
struct Binding {
    /// The keys, as the commands name them.
    keys: &'static str,
    /// Other keys that do the same, which the commands leave out.
    also: &'static str,
    /// What they do, as the commands say after the keys.
    does: &'static str,
    /// How the action bar names them; `None` when what they do is said by the commands alone.
    bar: Option<&'static str>,
    /// Whether a key of them can be answered now; `Err` says why not, as the commands do, and
    /// as the page does when the key is pressed all the same.
    ready: fn(&App, KeyCode) -> Result<(), String>,
    /// By its key alone, and never from the commands shown: what it does is not to be done
    /// by walking to it.
    by_key_alone: bool,
    act: fn(&mut App, KeyCode) -> Action,
}

impl Binding {
    fn new(keys: &'static str, does: &'static str, act: fn(&mut App, KeyCode) -> Action) -> Self {
        Self {
            keys,
            also: "",
            does,
            bar: None,
            ready: |_, _| Ok(()),
            by_key_alone: false,
            act,
        }
    }

    /// With other keys that do the same, which the commands leave out.
    fn also(self, also: &'static str) -> Self {
        Self { also, ..self }
    }

    /// Named in the action bar as `said`.
    fn in_bar(self, said: &'static str) -> Self {
        Self {
            bar: Some(said),
            ..self
        }
    }

    /// Named in the action bar as `said` where `said_it` says so.
    fn said_in_bar(self, said_it: bool, said: &'static str) -> Self {
        if said_it { self.in_bar(said) } else { self }
    }

    /// Answered only where `ready` says it can be.
    fn when(self, ready: fn(&App, KeyCode) -> Result<(), String>) -> Self {
        Self { ready, ..self }
    }

    /// By its key alone, and never run from the commands shown.
    fn by_key_alone(self) -> Self {
        Self {
            by_key_alone: true,
            ..self
        }
    }

    /// Whether `key` is one of them.
    fn answers(&self, key: KeyCode) -> bool {
        self.named().any(|named| named.answers(key))
    }

    /// The key named first, as the commands run what they name: of `j k`, `j` — the one that
    /// goes on.
    fn first(&self) -> KeyCode {
        self.keys
            .split_whitespace()
            .next()
            .and_then(Named::of)
            .map_or(KeyCode::Enter, Named::key)
    }

    /// Whether the action bar keeps it where it has no room for all: a yes, a no, a way out,
    /// and the commands.
    fn keeps(&self) -> bool {
        [
            KeyCode::Char('y'),
            KeyCode::Char('n'),
            KeyCode::Esc,
            KeyCode::Char('?'),
        ]
        .iter()
        .any(|key| self.answers(*key))
    }

    /// The keys as named: those said, and those left out.
    fn named(&self) -> impl Iterator<Item = Named> + '_ {
        self.keys
            .split_whitespace()
            .chain(self.also.split_whitespace())
            .filter_map(Named::of)
    }
}

/// A key as keys are named here, with what stands with it: an arrow with the letter that goes
/// the same way, `j` with down and `k` with up, and `Shift+Tab` with `Tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Named {
    Tab,
    Esc,
    Enter,
    Space,
    PageDown,
    PageUp,
    Home,
    End,
    /// An arrow, and that one alone.
    Arrow(KeyCode),
    /// A character, and the arrow that goes the same way when it is one of `j k J K g G h l`.
    Letter(char),
}

impl Named {
    /// What `name` stands for: a character, or `Tab`, `Esc`, `Enter`, `Space`, `PgDn`,
    /// `PgUp`, `Home`, `End` or an arrow. `None` for a name that is no key.
    fn of(name: &str) -> Option<Self> {
        Some(match name {
            "Tab" => Self::Tab,
            "Esc" => Self::Esc,
            "Enter" => Self::Enter,
            "Space" => Self::Space,
            "PgDn" => Self::PageDown,
            "PgUp" => Self::PageUp,
            "Home" => Self::Home,
            "End" => Self::End,
            "Up" => Self::Arrow(KeyCode::Up),
            "Down" => Self::Arrow(KeyCode::Down),
            "Left" => Self::Arrow(KeyCode::Left),
            "Right" => Self::Arrow(KeyCode::Right),
            _ => {
                let mut letters = name.chars();
                match (letters.next(), letters.next()) {
                    (Some(letter), None) => Self::Letter(letter),
                    _ => return None,
                }
            }
        })
    }

    /// Whether `key` is it, or what stands with it.
    fn answers(self, key: KeyCode) -> bool {
        match self {
            Self::Tab => matches!(key, KeyCode::Tab | KeyCode::BackTab),
            Self::Esc => key == KeyCode::Esc,
            Self::Enter => key == KeyCode::Enter,
            Self::Space => key == KeyCode::Char(' '),
            Self::PageDown => matches!(
                key,
                KeyCode::PageDown | KeyCode::Char('J') | KeyCode::Char(' ')
            ),
            Self::PageUp => matches!(key, KeyCode::PageUp | KeyCode::Char('K')),
            Self::Home => matches!(key, KeyCode::Home | KeyCode::Char('g')),
            Self::End => matches!(key, KeyCode::End | KeyCode::Char('G')),
            Self::Arrow(arrow) => key == arrow,
            Self::Letter(letter) => {
                matches!(key, KeyCode::Char(pressed) if pressed == letter)
                    || matches!(
                        (letter, key),
                        ('j', KeyCode::Down)
                            | ('k', KeyCode::Up)
                            | ('J', KeyCode::PageDown)
                            | ('K', KeyCode::PageUp)
                            | ('g', KeyCode::Home)
                            | ('G', KeyCode::End)
                            | ('h', KeyCode::Left)
                            | ('l', KeyCode::Right)
                    )
            }
        }
    }

    /// The key itself, as what names it is run from the commands shown.
    fn key(self) -> KeyCode {
        match self {
            Self::Tab => KeyCode::Tab,
            Self::Esc => KeyCode::Esc,
            Self::Enter => KeyCode::Enter,
            Self::Space => KeyCode::Char(' '),
            Self::PageDown => KeyCode::PageDown,
            Self::PageUp => KeyCode::PageUp,
            Self::Home => KeyCode::Home,
            Self::End => KeyCode::End,
            Self::Arrow(arrow) => arrow,
            Self::Letter(letter) => KeyCode::Char(letter),
        }
    }
}

/// Whether `key` is the one of a pair that goes on — `j` among `j k`, `Tab` before
/// `Shift+Tab`, `l` among `h l` —, and so which way the pair steps.
fn onward(key: KeyCode) -> bool {
    !matches!(
        key,
        KeyCode::Char('k')
            | KeyCode::Char('K')
            | KeyCode::Char('N')
            | KeyCode::Char('h')
            | KeyCode::Char('g')
            | KeyCode::Char('[')
            | KeyCode::Up
            | KeyCode::PageUp
            | KeyCode::BackTab
            | KeyCode::Left
            | KeyCode::Home
    )
}

/// How far a key steps: one on, or one back.
fn step(key: KeyCode) -> i32 {
    if onward(key) { 1 } else { -1 }
}

/// The keys of the page under everything: the workbench's when `bench`, else a thread on its
/// own — asked about again when `archived` says the archive holds it. What is done there
/// comes first, and how the page is read after.
fn page_keys(bench: bool, archived: bool) -> Vec<Binding> {
    let mut keys = Vec::new();
    if bench {
        keys.extend([
            Binding::new(
                "p",
                "before sending: the checker's findings, whom the cover letter goes to, what would go out",
                |app, _| {
                    app.fly();
                    Action::None
                },
            )
            .when(|app, _| app.panel_opens())
            .in_bar("p before sending"),
            Binding::new(
                "T",
                "trailers the review collected: ask b4 which, and add them",
                |app, _| {
                    app.ask_trailers();
                    Action::None
                },
            )
            .when(|app, _| app.trailers_asked().map(|_| ()))
            .in_bar("T trailers"),
        ]);
    }
    if bench || archived {
        keys.push(
            Binding::new(
                "r",
                if bench {
                    "ask b4 and the archive about every series again"
                } else {
                    "ask the archive about the thread again"
                },
                |app, _| {
                    app.refresh();
                    Action::None
                },
            )
            .when(|app, _| app.refreshable()),
        );
    }
    if bench {
        keys.extend([
            Binding::new(
                "x",
                "tick the comment under the mark, or untick it",
                |app, _| {
                    app.tick();
                    Action::None
                },
            )
            .when(|app, _| {
                app.comment_under_the_mark()
                    .map(|_| ())
                    .ok_or_else(|| String::from("the mark is on no comment"))
            }),
            Binding::new("[ ]", "previous, next version sent", |app, key| {
                app.step_version(onward(key));
                Action::None
            }),
            Binding::new("h l", "previous, next series", |app, key| {
                app.step_series(matches!(
                    key,
                    KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Right
                ));
                Action::None
            })
            .also("H L"),
        ]);
    } else {
        keys.push(Binding::new(
            "[ ]",
            "the series before in the thread, the one after",
            |app, key| {
                viewing(app, |view, thread| view.show_series(thread, onward(key)));
                Action::None
            },
        ));
    }
    keys.extend([
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "quit", |_, _| Action::Quit).in_bar("q quit"),
        Binding::new("j k", "line down, up", |app, key| {
            viewing(app, |view, _| view.move_by(i64::from(step(key))));
            Action::None
        }),
        Binding::new("PgDn PgUp", "page down, up", |app, key| {
            viewing(app, |view, _| view.page(onward(key)));
            Action::None
        }),
        Binding::new("g G", "top, bottom", |app, key| {
            viewing(app, |view, _| view.jump(onward(key)));
            Action::None
        }),
        Binding::new("n N", "next comment, previous comment", |app, key| {
            viewing(app, |view, _| {
                if onward(key) {
                    view.next_comment();
                } else {
                    view.previous_comment();
                }
            });
            Action::None
        }),
        Binding::new(
            "c C",
            "fold the comment under the mark, or all of them",
            |app, key| {
                viewing(app, |view, thread| {
                    if key == KeyCode::Char('C') {
                        let open = view
                            .rows()
                            .iter()
                            .filter_map(|row| row.comment())
                            .any(|comment| !view.is_folded(comment));
                        view.fold_cards(thread, open);
                    } else {
                        view.toggle_card(thread);
                    }
                });
                Action::None
            },
        ),
        Binding::new(
            "t",
            "comments that belong to no line: show, hide",
            |app, _| {
                viewing(app, |view, thread| view.toggle_top_comments(thread));
                Action::None
            },
        ),
        Binding::new("Tab", "next patch", |app, key| {
            viewing(app, |view, thread| view.show_patch(thread, onward(key)));
            Action::None
        }),
        Binding::new("w", "wrap long lines, or cut them", |app, _| {
            viewing(app, |view, thread| view.toggle_wrap(thread));
            Action::None
        }),
    ]);
    keys
}

/// The keys of the panel before sending, on `tab`: how it is walked and left first, then what
/// the tab does.
fn panel_keys(tab: Tab) -> Vec<Binding> {
    let mut keys = vec![
        Binding::new(
            "Tab",
            "findings, the cover letter, what would go out",
            |app, key| {
                let mut written_out = false;
                with_flight(app, |flight| written_out = flight.step_tab(onward(key)));
                if written_out {
                    app.write_out();
                }
                Action::None
            },
        )
        .in_bar("Tab switch"),
    ];
    keys.extend(match tab {
        Tab::Checks => vec![
            Binding::new(
                "Enter",
                "opens the finding under the mark in the editor, at its line",
                fix_the_finding,
            )
            .when(|app, _| app.finding_openable())
            .in_bar("Enter select"),
            Binding::new("r", "asks b4 again what the checker said", asked_again)
                .when(idle)
                .in_bar("r refresh"),
        ],
        Tab::Cover => vec![
            Binding::new("Enter", "writes the letter as marked", |app, _| {
                app.with_the_letter(Letter::Write);
                Action::None
            })
            .when(|app, _| app.letter_askable(Letter::Write))
            .in_bar("Enter select"),
            Binding::new(
                "r",
                "reads the series again, and the letter with it",
                |app, _| {
                    app.read_again();
                    Action::None
                },
            )
            .in_bar("r refresh"),
            Binding::new(
                "Space",
                "keeps the recipient under the mark in the letter, or drops them",
                |app, _| {
                    with_flight(app, Flight::toggle_kept);
                    Action::None
                },
            )
            .when(|app, _| app.recipient_under_the_mark().map(|_| ())),
            Binding::new(
                "c",
                "has b4 collect whom the patches name into the letter",
                |app, _| {
                    app.with_the_letter(Letter::Collect);
                    Action::None
                },
            )
            .when(|app, _| app.letter_askable(Letter::Collect)),
            Binding::new("e", "opens the letter in the editor", |app, _| {
                app.edit_letter()
            })
            .when(idle),
        ],
        Tab::Send => vec![
            Binding::new(
                "Enter",
                "shows the message under the mark as b4 wrote it",
                |app, _| {
                    with_flight(app, Flight::open_message);
                    Action::None
                },
            )
            .when(|app, _| app.message_openable())
            .in_bar("Enter select"),
            Binding::new("r", "asks b4 again", |app, _| {
                app.write_out();
                Action::None
            })
            .in_bar("r refresh"),
            Binding::new(
                "s",
                "sends: asked first, to you alone under the mark",
                |app, _| {
                    app.ask_to_send();
                    Action::None
                },
            )
            .when(|app, _| app.send_askable()),
            Binding::new("S", "has b4 sign as configured, or not at all", |app, _| {
                app.not_signing();
                Action::None
            })
            .when(idle),
        ],
    });
    keys.extend([
        Binding::new(
            "j k",
            "the next finding, recipient or message",
            |app, key| {
                with_flight(app, |flight| flight.step_mark(step(key)));
                Action::None
            },
        ),
        Binding::new("J K", "scroll", scrolling),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "close the panel", |app, _| {
            app.flight = None;
            Action::None
        })
        .also("p")
        .in_bar("Esc back"),
    ]);
    keys
}

/// The keys of a message shown as b4 wrote it, over the panel.
fn message_keys() -> Vec<Binding> {
    vec![
        Binding::new("j k", "scroll the message", scrolling).in_bar("j/k scroll"),
        Binding::new("Enter", "leaves the message", |app, _| {
            with_flight(app, Flight::open_message);
            Action::None
        })
        .in_bar("Enter back"),
        Binding::new("J K", "scroll the message", scrolling),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("q Esc", "close the panel", |app, _| {
            app.flight = None;
            Action::None
        })
        .also("p")
        .in_bar("Esc close"),
    ]
}

/// The keys of the box that asks whether anything goes out: once yes was said already, the
/// next yes sends what is under the mark. Named keys alone send nothing; no key is left
/// that would do what was not said.
fn confirm_keys(again: bool, whom: Whom) -> Vec<Binding> {
    vec![
        Binding::new(
            "y",
            if again {
                "sends what is under the mark"
            } else {
                "says yes; said once more, it sends what is under the mark"
            },
            said_yes,
        )
        .by_key_alone()
        .in_bar(match (again, whom) {
            (true, Whom::Myself) => "y send to you alone",
            (true, Whom::Everyone) => "y send to everyone",
            (false, _) => "y continue",
        }),
        Binding::new(
            "Tab",
            "moves the mark: to you alone, or to everyone",
            |app, _| {
                with_flight(app, Flight::move_the_mark);
                Action::None
            },
        )
        .also("Left Right h l")
        .said_in_bar(!again, "Tab change target"),
        Binding::new(
            "c",
            "copies the command under the mark through the terminal",
            copied,
        )
        .said_in_bar(!again, "c copy command"),
        Binding::new("Esc n q", "send nothing", send_nothing).in_bar(if again {
            "n cancel"
        } else {
            "Esc cancel"
        }),
        Binding::new("j k", "scroll", scrolling),
        Binding::new("?", "the commands, and what each does now", show_commands),
    ]
}

/// The keys of the box of the trailers the review collected: `y` among them when there are
/// some to add.
fn trailer_keys(to_add: bool) -> Vec<Binding> {
    let mut keys = Vec::new();
    if to_add {
        keys.push(
            Binding::new("y", "adds the trailers to the patches", |app, _| {
                app.add_trailers();
                Action::None
            })
            .by_key_alone()
            .in_bar("y add"),
        );
    }
    keys.extend([
        Binding::new("j k", "scroll", |app, key| {
            app.scroll_offer(i16::try_from(step(key)).unwrap_or(i16::MAX));
            Action::None
        })
        .in_bar("j/k scroll"),
        Binding::new("?", "the commands, and what each does now", show_commands)
            .in_bar("? commands"),
        Binding::new("Esc q T", "closes the box", |app, _| {
            app.offer = None;
            app.clear_room();
            Action::None
        })
        .in_bar("Esc close"),
    ]);
    keys
}

/// The keys of the commands shown over anything: the mark walks them, Enter does what is
/// under it, and nothing goes on to what is under them.
fn palette_keys() -> Vec<Binding> {
    vec![
        Binding::new(
            "j k",
            "move to the next command, the one before",
            |app, key| {
                app.step_command(step(key));
                Action::None
            },
        )
        .in_bar("j/k move"),
        Binding::new("Enter", "does the command under the mark", |app, _| {
            app.run_command()
        })
        .in_bar("Enter do"),
        Binding::new(
            "Esc ?",
            "closes the commands, and nothing else",
            |app, _| {
                app.palette = None;
                Action::None
            },
        )
        .also("q")
        .in_bar("Esc close"),
    ]
}

/// What a key does to the column, when a patch is shown.
fn viewing(app: &mut App, act: impl FnOnce(&mut View, &AnchoredThread)) {
    if let Phase::Showing { thread, view } = &mut app.phase {
        act(view, thread);
    }
}

/// Does `act` to the panel before sending, when it stands.
fn with_flight(app: &mut App, act: impl FnOnce(&mut Flight)) {
    if let Some(flight) = &mut app.flight {
        act(flight);
    }
}

/// The commands of what is shown are shown over it, from their first line, with the first of
/// them that can be run under the mark.
fn show_commands(app: &mut App, _: KeyCode) -> Action {
    let mark = app
        .commands()
        .iter()
        .position(|command| matches!(command.ready, Ready::Now))
        .unwrap_or(0);
    app.palette = Some(Palette { mark, top: 0 });
    Action::None
}

/// Whether b4 can be asked of: one thing at a time.
fn idle(app: &App, _: KeyCode) -> Result<(), String> {
    app.idle()
}

/// Scrolls what stands over the page: the panel, a message, or the box that asks.
fn scrolling(app: &mut App, key: KeyCode) -> Action {
    with_flight(app, |flight| {
        flight.scroll(i16::try_from(step(key)).unwrap_or(i16::MAX))
    });
    Action::None
}

fn fix_the_finding(app: &mut App, _: KeyCode) -> Action {
    app.fix_finding()
}

/// Asks b4 again what the checker said.
fn asked_again(app: &mut App, _: KeyCode) -> Action {
    app.check();
    Action::None
}

/// The box that asks whether anything goes out is closed, and nothing goes out.
fn send_nothing(app: &mut App, _: KeyCode) -> Action {
    with_flight(app, |flight| flight.confirm = None);
    Action::None
}

/// The yes of the box that asks whether anything goes out. The first is noted; the second
/// runs what is under the mark before the person, where b4 asks once more itself.
fn said_yes(app: &mut App, _: KeyCode) -> Action {
    let Some((step, whom)) = app.flight.as_mut().and_then(Flight::said_yes) else {
        return Action::None;
    };
    let Some((dir, series)) = app.held() else {
        return Action::None;
    };
    // What was looked over goes out for the series it was written out for, as the
    // repository holds it now and from the work tree it had then, and for no other.
    if let Err(why) = app.stands() {
        with_flight(app, |flight| flight.confirm = None);
        app.write_out_again(why);
        return Action::None;
    }
    match Git::at(&dir) {
        Ok(git) => {
            app.after = Some(After::Sent { whom });
            with_flight(app, |flight| flight.confirm = None);
            Action::Before(Before {
                step,
                env: git.environment().clone(),
                hand: Hand::Send {
                    branch: series.branch,
                },
            })
        }
        // Nothing runs without it: the box stays, and says why.
        Err(error) => {
            with_flight(app, |flight| flight.remark = Some(error.to_string()));
            Action::None
        }
    }
}

/// The command under the mark is copied through the terminal, and the box says so.
fn copied(app: &mut App, _: KeyCode) -> Action {
    let Some(command) = app.flight.as_ref().and_then(Flight::command_under_the_mark) else {
        return Action::None;
    };
    copy(&command);
    with_flight(app, |flight| {
        flight.remark = Some(format!(
            "{command}\nis copied, where the terminal keeps what is copied."
        ))
    });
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
        app.input().bar_style(),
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

/// The commands of the mode under them, over everything: those that can be run, each with
/// what it does; then those that cannot, each with why. The one under the mark is pointed at,
/// and kept in view.
fn draw_commands(frame: &mut Frame, app: &mut App, over: Rect) {
    // Where what a command does is said, in cells from the left: the mark, the keys, and a
    // space after each.
    const AT: usize = 12;
    let commands = app.commands();
    let mark = app
        .palette
        .as_ref()
        .map_or(0, |palette| palette.mark)
        .min(commands.len().saturating_sub(1));
    let width = 78.min(over.width);
    let room = usize::from(width.saturating_sub(2));
    let mut lines: Vec<Line> = Vec::new();
    let mut starts = Vec::with_capacity(commands.len());
    let mut lengths = Vec::with_capacity(commands.len());
    let mut none_refused = true;
    for (at, command) in commands.iter().enumerate() {
        if matches!(command.ready, Ready::Not(_)) && none_refused {
            none_refused = false;
            if at > 0 {
                lines.push(Line::from(String::new()));
            }
            let rule = "─".repeat(room.saturating_sub("── not now ".len()));
            lines.push(Line::from(format!("── not now {rule}").dim()));
        }
        let text = match &command.ready {
            Ready::Now => command.binding.does.to_owned(),
            Ready::ByKeyAlone => format!(
                "{} — by its key alone, and not from here",
                command.binding.does
            ),
            Ready::Not(why) => format!("{}\n{why}", command.binding.does),
        };
        let style = match (&command.ready, at == mark) {
            (Ready::Not(_), _) => Style::new().add_modifier(Modifier::DIM),
            (_, true) => Style::new().add_modifier(Modifier::BOLD),
            (_, false) => Style::new(),
        };
        starts.push(lines.len());
        let pieces = render::wrap(&render::printable(&text), room.saturating_sub(AT));
        lengths.push(pieces.len());
        for (n, piece) in pieces.into_iter().enumerate() {
            let head = if n > 0 {
                " ".repeat(AT)
            } else if at == mark {
                format!("›{:>9}  ", command.binding.keys)
            } else {
                format!("  {:>9}  ", command.binding.keys)
            };
            lines.push(Line::from(vec![
                Span::styled(head, style),
                Span::styled(piece, style),
            ]));
        }
    }
    // The box leaves a line above and below it, and is no taller than what is over the page.
    let inner = usize::from(over.height.saturating_sub(2).saturating_sub(2));
    let shown = lines.len().min(inner);
    // Scrolled no further than its last line, and never off the command under the mark.
    let last = lines.len().saturating_sub(shown);
    let mut top = app
        .palette
        .as_ref()
        .map_or(0, |palette| usize::from(palette.top))
        .min(last);
    if let Some(start) = starts.get(mark).copied() {
        let length = lengths.get(mark).copied().unwrap_or(1);
        if start < top {
            top = start;
        }
        if start + length > top + shown {
            top = (start + length).saturating_sub(shown);
        }
    }
    if let Some(palette) = app.palette.as_mut() {
        palette.top = u16::try_from(top).unwrap_or(u16::MAX);
    }
    let area = centered(over, width, u16::try_from(shown + 2).unwrap_or(u16::MAX));
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines)
            .scroll((u16::try_from(top).unwrap_or(u16::MAX), 0))
            .block(Block::bordered().title(format!(" commands · {} ", commands_of(app)))),
        area,
    );
}

/// What the commands shown are the commands of, as their box says.
fn commands_of(app: &App) -> String {
    match app.under() {
        Input::Page => String::from(if app.is_bench() {
            "the workbench"
        } else {
            "the thread"
        }),
        Input::Panel { tab } => tab.named().to_owned(),
        Input::Message => String::from("a message as b4 wrote it"),
        Input::Confirm { .. } => format!(
            "sending {}",
            app.flight
                .as_ref()
                .map_or("", |flight| flight.branch.as_str())
        ),
        Input::Trailers => app.offer.as_ref().map_or_else(String::new, |offer| {
            format!(
                "the trailers of the review of {} v{}",
                offer.branch, offer.version
            )
        }),
        Input::Palette => String::new(),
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
fn draw_offer(frame: &mut Frame, offer: &Offer, over: Rect) {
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

    /// The two ends of what the worker says to the workbench.
    type Said = (Sender<Message>, Receiver<Message>);

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn the_box_asks_anew_on_being_entered_and_on_its_second_yes_alone() {
        let first = Input::Confirm {
            again: false,
            whom: Whom::Myself,
        };
        let moved = Input::Confirm {
            again: false,
            whom: Whom::Everyone,
        };
        let second = Input::Confirm {
            again: true,
            whom: Whom::Myself,
        };
        assert!(first.asks_anew(Input::Page));
        assert!(first.asks_anew(Input::Panel { tab: Tab::Send }));
        assert!(second.asks_anew(first));
        assert!(
            !moved.asks_anew(first),
            "the mark moving is no new question"
        );
        assert!(
            !first.asks_anew(Input::Palette),
            "the commands closing back onto the box ask nothing anew"
        );
        assert!(!Input::Page.asks_anew(first));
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
    fn a_card_folds_and_the_commands_come_and_go() {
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
        assert_eq!(app.input(), Input::Palette);
        assert_eq!(
            app.under(),
            Input::Page,
            "the page stays under the commands"
        );
        // j is one of their own keys, and moves the mark in them; q is not, and closes them
        // alone: it quits nothing while it does.
        on_key(&mut app, pressed(KeyCode::Char('j')));
        assert_eq!(app.palette.as_ref().map(|palette| palette.mark), Some(1));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::None);
        assert_eq!(
            app.input(),
            Input::Page,
            "a key that is not theirs only closes them"
        );
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::Quit);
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
        assert!(
            !app.bindings().iter().any(|binding| binding.keys == "r"),
            "and the help says so"
        );

        let (app, _) = showing();
        assert!(
            app.bindings().iter().any(|binding| binding.keys == "r"),
            "a thread the archive holds is asked about again"
        );
        let (app, _) = workbench(vec![series("b4/probe", &[1])], None);
        assert!(
            app.bindings().iter().any(|binding| binding.keys == "x"),
            "and the workbench ticks"
        );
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

    /// What the status line says, and nothing where it says nothing.
    fn said(app: &App) -> String {
        state(app)
            .first()
            .map_or_else(String::new, ToString::to_string)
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
            bar(&app, 200),
            "y add · j/k scroll · ? commands · Esc close"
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
        assert_eq!(bar(&app, 200), "j/k scroll · ? commands · Esc close");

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
            app.bindings().iter().any(|binding| binding.keys == "Tab"),
            "the help tells of the panel's keys"
        );
        assert!(
            !app.bindings().iter().any(|binding| binding.keys == "x"),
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
        assert_eq!(
            before.hand,
            Hand::Send {
                branch: String::from("b4/probe")
            }
        );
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
            hand: before.hand.clone(),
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
        assert_eq!(
            before.hand,
            Hand::Send {
                branch: String::from("b4/probe")
            }
        );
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
        assert_eq!(before.hand, Hand::Editor);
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

    /// The workbench with what would go out written out — three messages — and the panel on
    /// that tab, b4 idle. What comes back is the repository, the workbench, where its jobs
    /// go, and the two ends of what the worker says to it.
    fn written_out() -> (tempfile::TempDir, App, Receiver<Job>, Said) {
        let repo = repository();
        let root = repo.path().to_path_buf();
        let series = checked_out(&root);
        let held = series.clone();
        let (mut app, given) = at(root.clone(), series);
        let (tx, rx) = mpsc::channel();
        on_key(&mut app, pressed(KeyCode::Char('p')));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        assert!(matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == root));
        assert!(matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root));
        tx.send(checked(Ok(Checks::default())))
            .expect("the answer arrives");
        tx.send(Message::Wrote(Box::new(Wrote {
            branch: String::from("b4/probe"),
            answer: Ok((
                standing_of(&root, &held),
                Written {
                    messages: (1..=3)
                        .map(|at| Whole {
                            of: Outgoing {
                                name: format!("{at:04}-probe.eml"),
                                subject: format!("probe: patch {at}"),
                                to: vec![String::from("List <list@example.org>")],
                                cc: Vec::new(),
                            },
                            text: format!(
                                "From: Probe <probe@example.org>\n\n{}",
                                (0..40).map(|n| format!("line {n}\n")).collect::<String>()
                            ),
                        })
                        .collect(),
                },
            )),
        })))
        .expect("the answer arrives");
        assert!(matches!(inbox(&rx, &mut app), Ok(None)));
        (repo, app, given, (tx, rx))
    }

    #[test]
    fn a_message_shown_as_b4_wrote_it_scrolls_with_j_and_k_and_answers_nothing_else() {
        let (_repo, mut app, given, _said) = written_out();
        assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
        assert_eq!(app.under(), Input::Message);
        assert_eq!(
            bar(&app, 200),
            "j/k scroll · Enter back · ? commands · Esc close"
        );
        let top = |app: &App| app.flight.as_ref().map_or(u16::MAX, Flight::scrolled);
        assert_eq!(top(&app), 0);
        for key in [KeyCode::Char('j'), KeyCode::Down] {
            on_key(&mut app, pressed(key));
        }
        assert_eq!(top(&app), 2, "j scrolls, as the action bar says");
        for key in [KeyCode::Char('k'), KeyCode::Up] {
            on_key(&mut app, pressed(key));
        }
        assert_eq!(top(&app), 0);
        on_key(&mut app, pressed(KeyCode::Char('J')));
        assert_eq!(top(&app), 1, "J scrolls here as on the tabs");

        // The keys of the tab under it answer to nothing while the message is shown.
        for key in ['s', 'S', 'r', 'x', 'l', ' '] {
            on_key(&mut app, pressed(KeyCode::Char(key)));
        }
        assert_eq!(app.under(), Input::Message);
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_none()),
            "nothing is asked"
        );
        assert!(
            matches!(given.try_recv(), Err(TryRecvError::Empty)),
            "b4 was asked nothing"
        );

        // Enter leaves the message for the list, which answers to its own keys again.
        on_key(&mut app, pressed(KeyCode::Enter));
        assert_eq!(app.under(), Input::Panel { tab: Tab::Send });
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('s'))), Action::None);
        assert!(
            app.flight
                .as_ref()
                .is_some_and(|panel| panel.confirm.is_some()),
            "s asks again"
        );
    }

    #[test]
    fn every_mode_answers_its_own_keys_alone_and_names_them_in_its_action_bar() {
        // Every key a keyboard says that is a key here.
        let mut every: Vec<KeyCode> = ('a'..='z')
            .chain('A'..='Z')
            .chain('0'..='9')
            .chain("[]-=/',.;\\`+_<>:\"@#$%&*()!~|{}^".chars())
            .map(KeyCode::Char)
            .collect();
        every.extend([
            KeyCode::Char(' '),
            KeyCode::Char('?'),
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Esc,
            KeyCode::Enter,
            KeyCode::PageDown,
            KeyCode::PageUp,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Up,
            KeyCode::Down,
        ]);
        let check = |app: &App, what: &str| {
            let bindings = app.keys();
            let mut answered = vec![0; bindings.len()];
            for key in &every {
                let of: Vec<usize> = bindings
                    .iter()
                    .enumerate()
                    .filter(|(_, binding)| binding.answers(*key))
                    .map(|(at, _)| at)
                    .collect();
                assert!(of.len() <= 1, "{what}: {key:?} answers {:?}", of);
                if let [at] = of[..] {
                    answered[at] += 1;
                }
            }
            assert!(
                answered.iter().all(|keys| *keys > 0),
                "{what}: a binding whose keys answer nothing: {answered:?}"
            );
            if app.palette.is_some() {
                assert_eq!(bar(app, 200), "j/k move · Enter do · Esc close", "{what}");
            } else {
                assert_eq!(
                    app.input(),
                    app.under(),
                    "{what}: the commands are not shown over it"
                );
                let said = bar(app, 200);
                for binding in &bindings {
                    if let Some(named) = binding.bar {
                        assert!(
                            said.contains(named),
                            "{what}: the action bar names {named}: {said}"
                        );
                    }
                }
            }
        };

        let (app, _given) = showing();
        check(&app, "a thread on its own");
        let (app, _given) = workbench(vec![series("b4/probe", &[1])], None);
        check(&app, "the workbench");
        let (_repo, mut app, _given, _said) = written_out();
        check(&app, "what would go out");
        on_key(&mut app, pressed(KeyCode::BackTab));
        check(&app, "the cover letter");
        on_key(&mut app, pressed(KeyCode::BackTab));
        check(&app, "the checker's findings");
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Enter));
        check(&app, "a message as b4 wrote it");
        on_key(&mut app, pressed(KeyCode::Enter));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        check(&app, "asked whether to send");
        on_key(&mut app, pressed(KeyCode::Char('y')));
        check(&app, "asked once more whether to send");
        on_key(&mut app, pressed(KeyCode::Tab));
        check(&app, "asked whether to send to everyone");
        on_key(&mut app, pressed(KeyCode::Char('?')));
        check(&app, "the commands shown");
        on_key(&mut app, pressed(KeyCode::Esc));
        on_key(&mut app, pressed(KeyCode::Esc));
        app.offer = Some(Offer {
            branch: String::from("b4/probe"),
            version: 1,
            said: String::from("nothing to add"),
            apply: None,
            top: 0,
        });
        check(&app, "the trailers");
        app.offer.as_mut().expect("the box of the trailers").apply = Some(adding());
        check(&app, "the trailers to add");
    }

    #[test]
    fn what_cannot_be_done_now_is_listed_after_what_can_with_why_and_is_not_done_from_there() {
        // A series sent nowhere: the trailers of its review cannot be asked for.
        let (mut app, given) = workbench(vec![series("b4/probe", &[])], None);
        while given.try_recv().is_ok() {
            app.done();
        }
        let named = |app: &App| {
            app.commands()
                .iter()
                .map(|command| (command.binding.keys, command.ready.clone()))
                .collect::<Vec<_>>()
        };
        let commands = named(&app);
        let first_refused = commands
            .iter()
            .position(|(_, ready)| matches!(ready, Ready::Not(_)))
            .expect("something cannot be done on a series sent nowhere");
        assert!(
            commands[..first_refused]
                .iter()
                .all(|(_, ready)| !matches!(ready, Ready::Not(_)))
        );
        assert!(
            commands[first_refused..]
                .iter()
                .all(|(_, ready)| matches!(ready, Ready::Not(_))),
            "{commands:?}"
        );
        assert_eq!(commands[first_refused].0, "T");
        assert!(matches!(
            &commands[first_refused].1,
            Ready::Not(why) if !why.is_empty()
        ));

        // Walked to from the commands, it is not done: b4 is asked nothing, and the commands
        // stay shown.
        on_key(&mut app, pressed(KeyCode::Char('?')));
        for _ in 0..first_refused {
            on_key(&mut app, pressed(KeyCode::Char('j')));
        }
        assert!(matches!(
            app.command_under_the_mark(),
            Some(Command {
                binding: Binding { keys: "T", .. },
                ..
            })
        ));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
        assert!(app.palette.is_some(), "the commands stay shown");
        assert!(app.offer.is_none(), "no trailers are asked for");
        assert!(
            matches!(given.try_recv(), Err(TryRecvError::Empty)),
            "b4 was asked nothing"
        );
    }

    /// What was drawn on a terminal of `cols` by `rows`, line by line, trailing spaces cut.
    fn drawn(app: &mut App, cols: u16, rows: u16) -> Vec<String> {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows))
            .expect("a terminal of the test's");
        terminal
            .draw(|frame| draw(frame, app))
            .expect("a drawing on it");
        let buffer = terminal.backend().buffer();
        (0..rows)
            .map(|row| {
                (0..cols)
                    .map(|col| buffer[(col, row)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// What the action bar says for `app` on lines `width` cells wide: its lines, the spaces
    /// around them cut, joined by newlines.
    fn bar(app: &App, width: usize) -> String {
        let said: Vec<(&str, bool)> = app
            .keys()
            .iter()
            .filter_map(|binding| binding.bar.map(|said| (said, binding.keeps())))
            .collect();
        render::actions(width, &said, app.input().bar_style())
            .iter()
            .map(|line| line.to_string().trim().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What was drawn, each line as the runs of one style it is made of.
    fn styled(app: &mut App, cols: u16, rows: u16) -> Vec<Vec<(String, Style)>> {
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows))
            .expect("a terminal of the test's");
        terminal
            .draw(|frame| draw(frame, app))
            .expect("a drawing on it");
        let buffer = terminal.backend().buffer();
        (0..rows)
            .map(|row| {
                let mut runs: Vec<(String, Style)> = Vec::new();
                for col in 0..cols {
                    let cell = &buffer[(col, row)];
                    match runs.last_mut() {
                        Some((text, style)) if *style == cell.style() => {
                            text.push_str(cell.symbol());
                        }
                        _ => runs.push((cell.symbol().to_string(), cell.style())),
                    }
                }
                runs
            })
            .collect()
    }

    /// The style of the first run drawn whose text holds `words`.
    fn look(runs: &[Vec<(String, Style)>], words: &str) -> Style {
        runs.iter()
            .flatten()
            .find(|(text, _)| text.contains(words))
            .map_or_else(|| panic!("{words} is on the page"), |(_, style)| *style)
    }

    /// The lines as one text, the box's borders gone and runs of spaces one: what was broken
    /// at a space reads as one again.
    fn read(lines: &[String]) -> String {
        lines
            .iter()
            .flat_map(|line| line.trim_matches('│').split_whitespace())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_action_bar_names_the_keys_of_what_answers_from_one_place() {
        let (app, _given) = showing();
        assert_eq!(bar(&app, 200), "? commands · q quit");
        let (app, _given) = workbench(vec![series("b4/probe", &[1])], None);
        assert_eq!(
            bar(&app, 200),
            "p before sending · T trailers · ? commands · q quit"
        );

        let (_repo, mut app, _given, _said) = written_out();
        let panel = "Tab switch · Enter select · r refresh · ? commands · Esc back";
        assert_eq!(bar(&app, 200), panel);
        on_key(&mut app, pressed(KeyCode::BackTab));
        on_key(&mut app, pressed(KeyCode::BackTab));
        assert_eq!(bar(&app, 200), panel, "on every tab");
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Tab));
        on_key(&mut app, pressed(KeyCode::Enter));
        assert_eq!(
            bar(&app, 200),
            "j/k scroll · Enter back · ? commands · Esc close"
        );
        on_key(&mut app, pressed(KeyCode::Enter));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        assert_eq!(
            bar(&app, 200),
            "y continue · Tab change target · c copy command · Esc cancel"
        );
        // Too many for a narrow line: the bar takes a second, and where two do not hold them
        // all the yes, the no and the way out stay, and the rest goes first.
        assert_eq!(
            bar(&app, 60),
            "y continue · Tab change target · c copy command\nEsc cancel"
        );
        assert_eq!(bar(&app, 30), "y continue · Esc cancel");
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert_eq!(bar(&app, 200), "y send to you alone · n cancel");
        on_key(&mut app, pressed(KeyCode::Tab));
        assert_eq!(bar(&app, 200), "y send to everyone · n cancel");
        on_key(&mut app, pressed(KeyCode::Char('?')));
        assert_eq!(bar(&app, 200), "j/k move · Enter do · Esc close");
        on_key(&mut app, pressed(KeyCode::Esc));
        on_key(&mut app, pressed(KeyCode::Esc));
        assert_eq!(bar(&app, 200), panel, "back on the panel");

        app.offer = Some(Offer {
            branch: String::from("b4/probe"),
            version: 1,
            said: String::from("nothing to add"),
            apply: None,
            top: 0,
        });
        assert_eq!(bar(&app, 200), "j/k scroll · ? commands · Esc close");
        app.offer.as_mut().expect("the box of the trailers").apply = Some(adding());
        assert_eq!(
            bar(&app, 200),
            "y add · j/k scroll · ? commands · Esc close"
        );
    }

    #[test]
    fn the_commands_are_shown_over_the_question_of_sending_and_a_yes_is_never_said_from_them() {
        let (_repo, mut app, given, _said) = written_out();
        on_key(&mut app, pressed(KeyCode::Char('s')));
        let asked = Input::Confirm {
            again: false,
            whom: Whom::Myself,
        };
        assert_eq!(app.under(), asked);

        // ? shows the commands over the question, which stands as it was.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('?'))), Action::None);
        assert_eq!(app.input(), Input::Palette);
        assert_eq!(app.under(), asked);
        // The mark stands on the first command that can be run from there, and the yes is
        // not one: gone to, Enter on it does nothing, and the commands stay.
        let first = app
            .commands()
            .iter()
            .position(|command| command.ready == Ready::Now);
        assert_eq!(first, Some(1), "past the yes, on what moves the mark");
        assert_eq!(app.palette.as_ref().map(|palette| palette.mark), first);
        on_key(&mut app, pressed(KeyCode::Char('k')));
        let under = app
            .command_under_the_mark()
            .expect("a command is under the mark");
        assert_eq!(under.binding.keys, "y");
        assert_eq!(under.ready, Ready::ByKeyAlone);
        assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
        assert_eq!(
            app.input(),
            Input::Palette,
            "nothing was run, and they stay"
        );
        assert!(
            app.flight
                .as_ref()
                .and_then(|panel| panel.confirm.as_ref())
                .is_some_and(|confirm| !confirm.again),
            "the question stands as it was: no yes was said"
        );
        // No key goes on to what is under them: a y there is no yes to sending, and an
        // escape closes the commands and not the question.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('y'))), Action::None);
        assert_eq!(app.input(), Input::Palette);
        assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::None);
        assert_eq!(app.input(), asked, "the question still stands");
        assert!(
            matches!(given.try_recv(), Err(TryRecvError::Empty)),
            "b4 was asked nothing"
        );
    }

    #[test]
    fn the_second_yes_is_asked_in_other_words_and_another_color_for_everyone_than_for_you_alone() {
        let (_repo, mut app, _given, _said) = written_out();
        on_key(&mut app, pressed(KeyCode::Char('s')));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        assert_eq!(
            app.under(),
            Input::Confirm {
                again: true,
                whom: Whom::Myself
            }
        );
        assert_eq!(bar(&app, 200), "y send to you alone · n cancel");
        // What a cell of the test's terminal is written as, with nothing added.
        let plain = Style::new()
            .fg(Color::Reset)
            .bg(Color::Reset)
            .underline_color(Color::Reset);
        let runs = styled(&mut app, 100, 24);
        assert_eq!(
            look(&runs, "y once more sends it to you alone"),
            plain,
            "to you alone is read as the page is"
        );
        assert_eq!(look(&runs, "y send to you alone"), plain);

        on_key(&mut app, pressed(KeyCode::Tab));
        assert_eq!(
            app.under(),
            Input::Confirm {
                again: true,
                whom: Whom::Everyone
            }
        );
        assert_eq!(bar(&app, 200), "y send to everyone · n cancel");
        let runs = styled(&mut app, 100, 24);
        let warning = plain.fg(Color::Yellow).add_modifier(Modifier::BOLD);
        assert_eq!(
            look(&runs, "y once more sends it to everyone"),
            warning,
            "to everyone is read as a warning"
        );
        assert_eq!(look(&runs, "y send to everyone"), warning);
    }

    #[test]
    fn on_a_small_terminal_the_bars_stay_and_the_question_stays_whole_over_what_scrolls() {
        let (_repo, mut app, _given, _said) = written_out();
        on_key(&mut app, pressed(KeyCode::Char('s')));
        on_key(&mut app, pressed(KeyCode::Char('y')));
        on_key(&mut app, pressed(KeyCode::Tab));
        for (cols, rows) in [(60, 16), (60, 18), (70, 20)] {
            let lines = drawn(&mut app, cols, rows);
            let last = usize::from(rows) - 1;
            assert_eq!(
                lines[last].trim(),
                "y send to everyone · n cancel",
                "{cols}x{rows}"
            );
            assert!(
                lines[last - 1].starts_with(" loreroll")
                    && lines[..last - 1].iter().any(|line| line.starts_with("└")),
                "the status line stays over the action bar, and the box over it:\n{lines:#?}"
            );
            let whole = read(&lines);
            for said in [
                " sending b4/probe · ",
                "what would go out for b4/probe, and to whom:",
                "b4 send --reflect",
                "y once more sends it to everyone.",
                "b4 asks once more on the terminal before anything leaves.",
            ] {
                assert!(whole.contains(said), "{said} on {cols}x{rows}:\n{lines:#?}");
            }
        }

        // Asked the first time, the bar takes two lines there: what scrolls gives way, and
        // neither the bar nor what the box asks.
        on_key(&mut app, pressed(KeyCode::Esc));
        on_key(&mut app, pressed(KeyCode::Char('s')));
        let lines = drawn(&mut app, 60, 16);
        assert_eq!(lines[15].trim(), "Esc cancel", "{lines:#?}");
        assert_eq!(
            lines[14].trim(),
            "y continue · Tab change target · c copy command",
            "{lines:#?}"
        );
        assert!(lines[13].starts_with(" loreroll"), "{lines:#?}");
        assert!(
            lines[..13]
                .iter()
                .any(|line| line.contains(" sending b4/probe · ")),
            "{lines:#?}"
        );
        let whole = read(&lines[..13]);
        assert!(
            whole.contains("y says yes to sending it to you alone") && whole.contains("3 messages"),
            "{lines:#?}"
        );
    }

    #[test]
    fn the_commands_shown_take_the_terminal_as_it_is_and_keep_the_one_under_the_mark_in_view() {
        let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
        on_key(&mut app, pressed(KeyCode::Char('?')));
        assert_eq!(app.input(), Input::Palette);
        assert_eq!(bar(&app, 200), "j/k move · Enter do · Esc close");

        // Too many for a small terminal: the box is as tall as what is over the page and no
        // taller — the status line and the action bar stay under it —, and the last of the
        // commands is below what it holds.
        let small = drawn(&mut app, 60, 16);
        let bottom = small
            .iter()
            .position(|line| line.starts_with("└"))
            .expect("the box's bottom");
        assert_eq!(
            bottom, 13,
            "over the status line and the action bar:\n{small:#?}"
        );
        assert!(
            small[1].starts_with("┌") && small[1].contains(" commands "),
            "{small:#?}"
        );
        assert!(small[14].contains(" comments "), "{small:#?}");
        assert_eq!(
            small[15].trim(),
            "j/k move · Enter do · Esc close",
            "{small:#?}"
        );
        assert!(
            !small.join(" ").contains("wrap long lines"),
            "more commands than the terminal holds:\n{small:#?}"
        );

        // j walks the mark to the last of them, which is kept in view; k walks it back.
        for _ in 0..100 {
            on_key(&mut app, pressed(KeyCode::Char('j')));
        }
        let end = drawn(&mut app, 60, 16);
        let pointed = end
            .iter()
            .position(|line| line.contains("›"))
            .expect("one is pointed at");
        let bottom = end
            .iter()
            .position(|line| line.starts_with("└"))
            .expect("the box's bottom");
        assert!(pointed < bottom, "inside the box:\n{end:#?}");
        assert!(
            end[pointed].contains("wrap long lines"),
            "the last command is under the mark:\n{end:#?}"
        );
        let last = app.palette.as_ref().map(|palette| palette.mark);
        assert!(last.unwrap_or(0) > 1, "walked past the first ones");
        on_key(&mut app, pressed(KeyCode::Char('k')));
        assert_eq!(
            app.palette.as_ref().map(|palette| palette.mark),
            last.map(|mark| mark - 1)
        );

        // ? closes them and does nothing else; q closes them alone, and quits nothing.
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('?'))), Action::None);
        assert!(
            app.palette.is_none(),
            "? closes them, and does nothing else"
        );
        on_key(&mut app, pressed(KeyCode::Char('?')));
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::None);
        assert!(app.palette.is_none(), "q closes them alone");
        assert_eq!(
            on_key(&mut app, pressed(KeyCode::Char('q'))),
            Action::Quit,
            "with them gone it quits"
        );

        // Where the terminal holds them whole, the box is as tall as they are and no taller.
        let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
        on_key(&mut app, pressed(KeyCode::Char('?')));
        let large = drawn(&mut app, 100, 30);
        let bottom = large
            .iter()
            .position(|line| line.trim_start().starts_with("└"))
            .expect("the box's bottom");
        assert!(
            bottom < 28,
            "shorter than the terminal, over its bars:\n{large:#?}"
        );
    }
}
