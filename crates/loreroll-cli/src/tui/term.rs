//! Terminal takeover, restoration, and signal handling.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal};
use std::panic;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use loreroll_core::lore::{Cache, LoreClient};
use ratatui::crossterm::event;
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{LeaveAlternateScreen, disable_raw_mode};
use signal_hook::consts::SIGWINCH;
use signal_hook::flag;

use super::Outcome;
use crate::Failure;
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
