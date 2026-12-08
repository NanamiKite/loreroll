//! Terminal takeover, restoration, signal handling, editor handoff, and clipboard output.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal, Write};
use std::panic;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use loreroll_core::action;
use loreroll_core::lore::{Cache, LoreClient};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event;
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::Rect;
use signal_hook::consts::SIGWINCH;
use signal_hook::flag;

use super::Outcome;
use super::app::{App, Before};
use crate::Failure;
/// Whether a step is running before the person — an editor. A break typed then is the
/// editor's: it was typed to the editor, and it ends nothing here.
pub(super) static WITH_THE_PERSON: AtomicBool = AtomicBool::new(false);

/// How long a look for a key waits while a worker has news to bring.
pub(super) const POLL: Duration = Duration::from_millis(50);
/// The same once nothing is waited for.
pub(super) const IDLE_POLL: Duration = Duration::from_millis(500);

thread_local! {
    /// Whether this is the thread the terminal was taken on. Only that one gives it back.
    static ON_STAGE: Cell<bool> = const { Cell::new(false) };
}
/// Takes the terminal for as long as `show` runs, and sees it given back however that ends.
pub(super) fn showing(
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
/// Runs the step where the person sees it — an editor — and goes on with what follows it
/// before the page is shown again: the terminal is the person's for as long as the step runs,
/// and what follows it must not be cut short by a signal that landed meanwhile, which is read
/// only once the page is back.
pub(super) fn before_the_person(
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
    let answer = action::in_person(&before.step, &before.env, stdin);
    WITH_THE_PERSON.store(false, Ordering::Relaxed);
    app.came_back(before, answer);
    back_on_the_page(terminal, keys)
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
pub(super) enum Came {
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
pub(super) struct Keys {
    /// `/dev/tty`, when the standard input is no terminal.
    tty: Option<File>,
    /// Whether the window changed its size since the page was last drawn for it.
    resized: Arc<AtomicBool>,
}

impl Keys {
    pub(super) fn of_stdin() -> io::Result<Self> {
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
    pub(super) fn came(&self, wait: Duration) -> Came {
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
    pub(super) fn gone(&self) -> bool {
        matches!(self.came(Duration::ZERO), Came::Gone)
    }

    /// Drops the keys read of the terminal and not answered yet: those typed ahead of what
    /// the page shows now. What could not be read of a terminal that went is not read.
    fn drop_typed_ahead(&self) {
        while !self.gone() && event::poll(Duration::ZERO).unwrap_or(false) && event::read().is_ok()
        {
        }
    }
}
/// Stands for the terminal state a session enters, and leaves it when dropped.
pub(super) struct RawMode;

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
/// Puts `text` where the terminal keeps what is copied, for the person to paste elsewhere:
/// told to the terminal itself, which one that keeps nothing of the kind ignores.
pub(super) fn copy(text: &str) {
    let kept = base64::engine::general_purpose::STANDARD.encode(text);
    let mut out = io::stdout().lock();
    let _ = write!(out, "\x1b]52;c;{kept}\x07");
    let _ = out.flush();
}
