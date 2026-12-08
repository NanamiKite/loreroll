//! The interface on a terminal of its own, and the terminal as it is left.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "support/archive.rs"]
mod archive;
#[path = "support/mbox.rs"]
mod mbox;
#[allow(dead_code)]
#[path = "support/repository.rs"]
mod repository;

use archive::{Answer, Archive, gzipped};

use base64::Engine as _;

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_loreroll");
/// What a terminal is told when a program enters its alternate screen, and when it leaves.
const ENTERS_THE_SCREEN: &str = "\x1b[?1049h";
const LEAVES_THE_SCREEN: &str = "\x1b[?1049l";
/// What a terminal is told each time the page is drawn, whatever the page says: its cursor is
/// hidden for it.
const HIDES_THE_CURSOR: &str = "\x1b[?25l";
/// The longest a turn waits for keys is half a second. A turn woken by the window comes in
/// milliseconds; one woken by time comes when that wait ran out.
const HALF_OF_THE_LONGEST_WAIT: Duration = Duration::from_millis(250);

/// A thread on disk, for the interface to open.
#[allow(clippy::expect_used)]
fn thread_on_disk() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("thread.mbox");
    std::fs::write(&path, mbox::thread("Needs a comment.")).expect("the thread is written");
    (dir, path)
}

/// The interface running on a terminal nothing else uses.
struct Session {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    keys: Box<dyn Write + Send>,
    /// Everything the terminal was sent.
    shown: Arc<Mutex<String>>,
    /// The terminal's settings before the interface started.
    before: String,
    /// What is kept as long as the interface runs: a thread read from a file, the home of a
    /// workbench.
    kept: Vec<TempDir>,
}

#[allow(clippy::expect_used)]
impl Session {
    fn start(file: &Path) -> Self {
        Self::spawn(&["open", "--file", &file.to_string_lossy()])
    }

    /// The program on a terminal nothing else uses, with these arguments.
    fn spawn(args: &[&str]) -> Self {
        Self::started(args, None, None)
    }

    /// The same with the thread read from a file in place of the terminal's keyboard: the
    /// program's standard input is no terminal then, as when the thread is piped in.
    fn spawn_fed(thread: &[u8]) -> Self {
        let kept = tempfile::tempdir().expect("a directory");
        let path = kept.path().join("thread.mbox");
        std::fs::write(&path, thread).expect("the thread is written");
        let mut session = Self::started(&["open", "-"], Some(path), None);
        session.kept.push(kept);
        session
    }

    /// The workbench on a terminal nothing else uses, started in `dir` with nothing of the
    /// test's own environment but `env`.
    fn in_dir(dir: &Path, env: &[(&str, &str)]) -> Self {
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(name, value)| (String::from(*name), String::from(*value)))
            .collect();
        Self::started(&[], None, Some((dir, &env)))
    }

    /// The program on a terminal nothing else uses. `input` is a file its standard input is
    /// fed from; `at` is the directory it is started in, with the whole of its environment in
    /// place of the test's own.
    fn started(
        args: &[&str],
        input: Option<std::path::PathBuf>,
        at: Option<(&Path, &[(String, String)])>,
    ) -> Self {
        let pair = portable_pty::native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("a terminal");
        let before = format!("{:?}", pair.master.get_termios());
        // A shell gives the program its input from somewhere else, with the terminal kept
        // for what it draws.
        let mut command = input.map_or_else(
            || {
                let mut command = CommandBuilder::new(EXE);
                command.args(args);
                command
            },
            |input| {
                let mut command = CommandBuilder::new("sh");
                command.arg("-c");
                command.arg(format!("exec \"$0\" {} < \"$1\"", args.join(" ")));
                command.arg(EXE);
                command.arg(input);
                command
            },
        );
        command.env("TERM", "xterm-256color");
        if let Some((dir, env)) = at {
            command.cwd(dir);
            command.env_clear();
            command.env("PATH", std::env::var("PATH").expect("a path"));
            command.env("TERM", "xterm-256color");
            command.env("PYTHONDONTWRITEBYTECODE", "1");
            for (name, value) in env {
                command.env(name, value);
            }
        }
        let child = pair
            .slave
            .spawn_command(command)
            .expect("the interface starts");
        // A session that never ends must fail the test, not hang the suite.
        let mut killer = child.clone_killer();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(30));
            let _ = killer.kill();
        });
        let shown = Arc::new(Mutex::new(String::new()));
        let reader = pair
            .master
            .try_clone_reader()
            .expect("the screen can be read");
        let collected = Arc::clone(&shown);
        thread::spawn(move || {
            let mut reader = reader;
            let mut bytes = [0; 8192];
            while let Ok(len) = reader.read(&mut bytes) {
                if len == 0 {
                    break;
                }
                collected
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_str(&String::from_utf8_lossy(&bytes[..len]));
            }
        });
        let keys = pair.master.take_writer().expect("keys can be sent");
        Self {
            master: pair.master,
            child,
            keys,
            shown,
            before,
            kept: Vec::new(),
        }
    }

    /// Whether the interface has drawn `text`.
    fn shows(&self, text: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self
                .shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(text)
            {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Whether the interface has drawn every one of `texts` on its screen. The screen is
    /// read as it stands, not as it was written: a screen that changes in part is written in
    /// parts, and what it says comes out cut.
    fn shows_all(&self, texts: &[&str]) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if texts.iter().all(|text| screen(self).contains(text)) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Whether the screen as it stands comes to say every one of `texts` and none of `gone`.
    fn comes_to(&self, texts: &[&str], gone: &[&str]) -> bool {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let page = screen(self);
            if texts.iter().all(|text| page.contains(text))
                && gone.iter().all(|text| !page.contains(text))
            {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn press(&mut self, key: &[u8]) {
        self.keys.write_all(key).expect("the key is sent");
        self.keys.flush().expect("the key goes out");
    }

    /// Waits out the moment a box that asks whether anything goes out is given to be read
    /// before its keys count.
    fn looked_over(&self) {
        thread::sleep(Duration::from_millis(700));
    }

    /// Waits until the program ends or the screen says `stuck`, for as long as `patience`:
    /// whether it is `stuck` that came. A signal is held off while b4 has the terminal, so a
    /// session left at b4's own question would never end: a test says so before it fails.
    fn ends_or_shows(&mut self, patience: Duration, stuck: &str) -> bool {
        let deadline = Instant::now() + patience;
        let said = |shown: &str| shown.contains(stuck);
        while Instant::now() < deadline {
            let ended = self
                .child
                .try_wait()
                .expect("the interface is asked whether it ended")
                .is_some();
            let shown = said(&self.shown.lock().unwrap_or_else(PoisonError::into_inner));
            if ended || shown {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        said(&self.shown.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Waits for the interface to end, and for the last thing it had to say. The reader goes
    /// on collecting after the program has ended, so the end of it is waited for, not
    /// assumed to have arrived.
    fn end(mut self, last: &str) -> Ended {
        let code = self.child.wait().expect("the interface ends").exit_code();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut shown;
        loop {
            shown = self
                .shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if shown.contains(last) || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ended {
            code,
            shown,
            // Whether the terminal has the settings it had before the interface started.
            terminal_is_as_it_was: format!("{:?}", self.master.get_termios()) == self.before,
        }
    }
}

/// A session that ended.
struct Ended {
    code: u32,
    /// Everything the terminal was sent.
    shown: String,
    terminal_is_as_it_was: bool,
}

#[allow(clippy::expect_used)]
fn started() -> (TempDir, Session) {
    let (dir, path) = thread_on_disk();
    let session = Session::start(&path);
    assert!(
        session.shows("comment."),
        "the comment is on the screen:\n{}",
        session
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
    );
    (dir, session)
}

#[test]
fn the_keys_answer_and_quitting_leaves_the_terminal_as_it_was() {
    let (_dir, mut session) = started();
    session.press(b"?");
    assert!(
        session.shows_all(&[
            " commands · the thread ",
            "g G  top, bottom",
            "j/k move · Enter do · Esc close",
        ]),
        "the commands of the page are on the screen, with how they are walked:\n{}",
        screen(&session)
    );
    // j is one of their own: it moves the mark in them. q is not, and closes them alone:
    // it quits nothing while it does.
    session.press(b"j");
    assert!(
        session.shows_all(&["j/k move · Enter do · Esc close"]),
        "the commands are still shown, and say how they leave:\n{}",
        screen(&session)
    );
    session.press(b"q");
    assert!(
        session.comes_to(&["? commands"], &["Enter do"]),
        "q closed the commands, and the page is back:\n{}",
        screen(&session)
    );
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0);
    assert!(ended.shown.contains(ENTERS_THE_SCREEN));
    assert!(
        ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN),
        "the last thing the terminal is told is to leave the alternate screen"
    );
    assert!(
        ended.terminal_is_as_it_was,
        "raw mode is gone with the interface"
    );
}

#[test]
fn ctrl_c_on_the_keyboard_closes_the_thread() {
    let (_dir, mut session) = started();
    session.press(b"\x03");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0);
    assert!(ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN));
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn keys_said_together_are_all_answered() {
    let (_dir, mut session) = started();
    // One write of the keyboard holds them all, as a paste does: so does one read.
    session.press(b"jjjjq");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(
        ended.code, 0,
        "the last key is answered though the terminal said nothing more"
    );
    assert!(ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN));
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn a_window_that_changes_its_size_is_drawn_again_at_once_and_ends_nothing() {
    let (_dir, mut session) = started();
    let narrow = 60;
    let wider = |page: &str| page.lines().any(|line| line.chars().count() > narrow);
    assert!(
        wider(&screen(&session)),
        "the page is drawn wider than the window is made:\n{}",
        screen(&session)
    );
    let turns = |session: &Session| {
        session
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .matches(HIDES_THE_CURSOR)
            .count()
    };

    // The window is changed right after a turn drew the page: the wait for keys that turn
    // then sits out only just began.
    let before = turns(&session);
    while turns(&session) == before {
        thread::sleep(Duration::from_millis(2));
    }
    let drawn = turns(&session);
    session
        .master
        .resize(PtySize {
            rows: 24,
            cols: narrow as u16,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("the window is made narrower");
    let changed = Instant::now();
    while turns(&session) == drawn && changed.elapsed() < HALF_OF_THE_LONGEST_WAIT {
        thread::sleep(Duration::from_millis(2));
    }
    let woken = changed.elapsed();

    // What a turn draws reaches the terminal in parts: the page is waited for, the turn was
    // not.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && wider(&screen(&session)) {
        thread::sleep(Duration::from_millis(20));
    }
    let page = screen(&session);
    assert!(
        turns(&session) > drawn
            && woken < HALF_OF_THE_LONGEST_WAIT
            && !wider(&page)
            && page.contains("comment."),
        "the page is drawn for the narrower window at once, with no key said: {} turns in {} ms:\n{page}",
        turns(&session) - drawn,
        woken.as_millis()
    );

    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "a resize ends nothing");
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn a_signal_ends_the_thread_with_its_number_and_leaves_the_terminal_as_it_was() {
    for (signal, code) in [("INT", 130), ("TERM", 143), ("HUP", 129)] {
        let (_dir, session) = started();
        let pid = session
            .child
            .process_id()
            .expect("the interface has a process");
        let sent = Command::new("sh")
            .args(["-c", &format!("kill -{signal} {pid}")])
            .status();
        assert!(sent.expect("the signal is sent").success());
        let ended = session.end(LEAVES_THE_SCREEN);
        assert_eq!(ended.code, code, "SIG{signal}");
        assert!(ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN));
        assert!(ended.terminal_is_as_it_was, "SIG{signal} leaves raw mode");
    }
}

/// The interface with `args` on a terminal of the test's own, which is the controlling
/// terminal of no session: when the terminal goes, no hang-up reaches the interface. What
/// comes back is the terminal, and the interface's process.
#[allow(clippy::expect_used)]
fn on_a_terminal_of_ours(args: &[&str]) -> (std::fs::File, std::process::Child) {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::pty::{OpenptFlags, openpt, ptsname, unlockpt};
    use rustix::termios::{Winsize, tcsetwinsize};

    // The master is no one's to inherit: held by the interface, it would keep the terminal.
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::CLOEXEC).expect("a terminal");
    // A terminal comes locked: its other end is no one's to open until it is unlocked.
    unlockpt(&master).expect("the terminal is unlocked");
    // A terminal comes with no size, and nothing is drawn on one without.
    tcsetwinsize(
        &master,
        Winsize {
            ws_row: 24,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .expect("the terminal has a size");
    let name = ptsname(&master, Vec::new()).expect("the terminal's other end is named");
    let name = name.to_string_lossy().into_owned();
    // The other end is the controlling terminal of no session, whatever session runs the test.
    let other_end = || {
        Stdio::from(
            open(
                name.as_str(),
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY,
                Mode::empty(),
            )
            .expect("the terminal's other end"),
        )
    };
    let child = Command::new(EXE)
        .args(args)
        .env("TERM", "xterm-256color")
        .stdin(other_end())
        .stdout(other_end())
        .stderr(other_end())
        .spawn()
        .expect("the interface starts");
    (std::fs::File::from(master), child)
}

/// What the interface says on `terminal` until it says `text`, or twenty seconds went by.
#[allow(clippy::expect_used)]
fn said_until(mut terminal: &std::fs::File, text: &str) -> String {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let mut said = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !said.contains(text) && Instant::now() < deadline {
        let mut ready = [PollFd::new(terminal, PollFlags::IN)];
        let turn = Timespec::try_from(Duration::from_millis(50)).expect("a wait");
        let _ = poll(&mut ready, Some(&turn));
        if ready[0].revents().contains(PollFlags::IN) {
            let mut bytes = [0u8; 8192];
            let len = terminal.read(&mut bytes).expect("the terminal is read");
            if len == 0 {
                break;
            }
            said.push_str(&String::from_utf8_lossy(&bytes[..len]));
        }
    }
    said
}

#[test]
fn a_terminal_that_goes_unsaid_ends_the_thread_as_a_hang_up_does() {
    let (_dir, path) = thread_on_disk();
    let path = path.to_str().expect("text");
    let (terminal, mut child) = on_a_terminal_of_ours(&["open", "--file", path]);
    let subject = "frobnicator: check the return value";
    let said = said_until(&terminal, subject);
    assert!(
        said.contains(subject),
        "the thread is on the terminal:\n{}",
        said.chars().filter(|c| !c.is_control()).collect::<String>()
    );

    // Whoever showed the terminal closed it. No hang-up reaches the interface: the terminal
    // is the controlling one of no session.
    drop(terminal);
    assert_eq!(
        ended_left_alone(&mut child),
        Some(129),
        "the interface ends with the number of a hang-up, and is not left running"
    );
}

#[test]
fn a_terminal_that_goes_once_keys_were_answered_ends_the_thread_as_a_hang_up_does() {
    let (_dir, path) = thread_on_disk();
    let path = path.to_str().expect("text");
    let (mut terminal, mut child) = on_a_terminal_of_ours(&["open", "--file", path]);
    // The page is waited for first: a key said before the terminal is taken is kept by the
    // terminal, and answered by no one.
    let subject = "frobnicator: check the return value";
    assert!(
        said_until(&terminal, subject).contains(subject),
        "the thread is on the terminal"
    );
    terminal.write_all(b"?").expect("the key is said");
    // What is drawn comes word by word, with the terminal's codes between: a word the help
    // alone has is looked for.
    let said = said_until(&terminal, "PgDn");
    assert!(
        said.contains("PgDn"),
        "the keys are answered on the terminal:\n{}",
        said.chars().filter(|c| !c.is_control()).collect::<String>()
    );

    drop(terminal);
    assert_eq!(
        ended_left_alone(&mut child),
        Some(129),
        "the interface ends with the number of a hang-up, and is not left running"
    );
}

/// How the interface ended within ten seconds of being left alone: its exit code when it
/// ended on its own, and nothing when it had to be made to.
fn ended_left_alone(child: &mut std::process::Child) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    }
}

#[test]
fn a_thread_to_be_read_from_the_terminal_is_refused_before_the_terminal_is_taken() {
    for args in [&["open", "-"][..], &["open", "--json", "-"][..]] {
        let session = Session::spawn(args);

        let ended = session.end("pipe the thread in");

        assert_eq!(ended.code, 2, "{args:?}");
        assert!(
            ended.shown.contains("pipe the thread in"),
            "the reader is told what to do:\n{}",
            ended.shown
        );
        assert!(
            !ended.shown.contains(ENTERS_THE_SCREEN),
            "the terminal was never taken"
        );
        assert!(ended.terminal_is_as_it_was);
    }
}

#[test]
fn a_thread_piped_in_is_shown_on_the_terminal_and_the_keys_still_work() {
    let mut session = Session::spawn_fed(&mbox::thread("Needs a comment."));
    assert!(
        session.shows("comment."),
        "the piped thread is on the screen"
    );

    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 0);
    assert!(ended.terminal_is_as_it_was);
}

/// The terminal's size, as the sessions here open it.
const ROWS: usize = 24;
const COLS: usize = 100;

/// What the terminal shows, as lines. Each cell is what was written at its place last, so a
/// screen drawn in parts reads whole.
fn screen(session: &Session) -> String {
    let shown = session.shown.lock().unwrap_or_else(PoisonError::into_inner);
    let mut cells = vec![vec![' '; COLS]; ROWS];
    let (mut row, mut col) = (0, 0);
    let mut chars = shown.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            match c {
                '\r' => col = 0,
                '\n' => row = (row + 1).min(ROWS - 1),
                c if !c.is_control() => {
                    if col < COLS {
                        cells[row][col] = c;
                    }
                    col += 1;
                }
                _ => {}
            }
            continue;
        }
        match chars.next() {
            // A control sequence says where what follows is written.
            Some('[') => {
                let mut params = String::new();
                let mut code = ' ';
                for c in chars.by_ref() {
                    if matches!(c, '0'..='9' | ';' | '?') {
                        params.push(c);
                    } else {
                        code = c;
                        break;
                    }
                }
                let count = |at: usize| {
                    params
                        .split(';')
                        .nth(at)
                        .and_then(|param| param.parse::<usize>().ok())
                        .unwrap_or(1)
                        .max(1)
                };
                match code {
                    'H' | 'f' => {
                        row = (count(0) - 1).min(ROWS - 1);
                        col = (count(1) - 1).min(COLS - 1);
                    }
                    'A' => row = row.saturating_sub(count(0)),
                    'B' => row = (row + count(0)).min(ROWS - 1),
                    'C' => col = (col + count(0)).min(COLS - 1),
                    'D' => col = col.saturating_sub(count(0)),
                    'J' if params.starts_with('2') => cells = vec![vec![' '; COLS]; ROWS],
                    'K' => cells[row][col..].fill(' '),
                    _ => {}
                }
            }
            // An operating system's sequence ends on a bell, and a character set's on its
            // name.
            Some(']') => {
                chars.by_ref().find(|c| *c == '\x07');
            }
            Some('(') | Some(')') => {
                chars.next();
            }
            _ => {}
        }
    }
    cells
        .iter()
        .map(|row| row.iter().collect::<String>().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a run of the workbench needs: a home of its own, the archive on this machine, and
/// none of the person's own git configuration.
fn surroundings(archive: &str, home: &str) -> Vec<(&'static str, String)> {
    vec![
        ("HOME", String::from(home)),
        ("LORE_BASE_URL", String::from(archive)),
        ("GIT_CONFIG_GLOBAL", String::from("/dev/null")),
        ("GIT_CONFIG_NOSYSTEM", String::from("1")),
    ]
}

#[test]
fn the_workbench_shows_the_review_of_what_a_series_sent_and_keeps_what_is_ticked() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let repo = repository::repo(repository::COVER_SENT, true);
    let home = tempfile::tempdir().expect("a home");
    let home = home.path().to_str().expect("text");
    let surroundings = surroundings(&archive.base_url, home);
    let surroundings = surroundings
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect::<Vec<_>>();
    let mut session = Session::in_dir(repo.path(), &surroundings);
    assert!(
        session.shows("comment."),
        "the review of what the series sent is on the screen:\n{}",
        screen(&session)
    );
    session.press(b"n");
    session.press(b"x");
    assert!(
        session.shows("[x]"),
        "the comment under the mark is ticked, and its card says so:\n{}",
        screen(&session)
    );
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0);
    assert!(ended.terminal_is_as_it_was);

    // The tick is where the next run finds it.
    let status = Command::new(EXE)
        .current_dir(repo.path())
        .env_clear()
        .env("PATH", std::env::var("PATH").expect("a path"))
        .envs(surroundings)
        .args(["status", "--json"])
        .output()
        .expect("the status is told");
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("stdout is one JSON document");
    assert_eq!(
        status["series"][0]["review"]["ticked"].as_u64(),
        Some(1),
        "{status}"
    );
}

/// The trailer the review of v1 collected.
const REVIEWED: &str = "Reviewed-by: Rev <rev@example.org>";

/// Whether b4 and git-filter-repo run here.
fn b4_is_here() -> bool {
    if repository::has(&["b4", "--version"])
        && repository::has(&["git", "filter-repo", "--version"])
    {
        return true;
    }
    eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
    false
}

/// The workbench on a series whose review collected a trailer, with the review on the
/// screen. `scratch` is `TMPDIR`: a directory of the test's, where the mailbox b4 reads is
/// written. `more` is added to the program's surroundings. What comes back is the home of
/// the program's own, the repository, and the session.
#[allow(clippy::expect_used)]
fn workbench(scratch: &TempDir, more: &[(&str, &str)]) -> (TempDir, TempDir, Session) {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread(&format!("Needs a comment.\n\n{REVIEWED}"))),
        etag: "\"v1\"",
    });
    let repo = repository::repo(repository::COVER_SENT, true);
    repository::checkout(repo.path(), "b4/probe");
    let home = tempfile::tempdir().expect("a home");
    let mut surroundings = surroundings(&archive.base_url, home.path().to_str().expect("text"));
    surroundings.push(("TMPDIR", scratch.path().display().to_string()));
    let surroundings = surroundings
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .chain(more.iter().copied())
        .collect::<Vec<_>>();
    let session = Session::in_dir(repo.path(), &surroundings);
    assert!(
        session.shows("comment."),
        "the review of what the series sent is on the screen:\n{}",
        screen(&session)
    );
    (home, repo, session)
}

/// The same once `T` was pressed: the box of trailers is over the page, and b4 said what it
/// would add. What comes back is the repository, the directory the mailbox b4 reads is
/// written to, and the session.
#[allow(clippy::expect_used)]
fn offered() -> (TempDir, TempDir, Session) {
    let scratch = tempfile::tempdir().expect("a directory for what is written out");
    let (_home, repo, mut session) = workbench(&scratch, &[]);

    // The box over the page says which trailers b4 would add, and the command that adds them.
    session.press(b"T");
    let shown = [
        "+ Reviewed-by: Rev <rev@example.org>",
        "y adds them to the patches, running in ",
        "trailers -u --use-local-mbox ",
        "p1@example.org",
    ];
    assert!(
        session.shows_all(&shown),
        "the box lists what b4 would add, and the command that adds it:\n{}",
        screen(&session)
    );
    assert!(
        !repository::said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "nothing is added before it is said so"
    );
    (repo, scratch, session)
}

/// Whether nothing is left in the directory the mailbox for b4 was written to.
#[allow(clippy::expect_used)]
fn nothing_left(scratch: &TempDir) -> bool {
    scratch
        .path()
        .read_dir()
        .expect("the directory")
        .next()
        .is_none()
}

#[test]
fn the_trailers_are_asked_of_b4_in_the_workbench_and_added_once_said_so() {
    if !b4_is_here() {
        return;
    }
    let (repo, scratch, mut session) = offered();

    // Said so, b4 adds them, and the box says what it did.
    session.press(b"y");
    assert!(
        session.shows_all(&["Trailers updated."]),
        "the box says what b4 did:\n{}",
        screen(&session)
    );
    // The first q closes the box; the second ends the workbench.
    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        repository::said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "the patch says who reviewed it"
    );
    assert!(
        nothing_left(&scratch),
        "the mailbox b4 read goes with the workbench"
    );
}

#[test]
fn quitting_while_b4_adds_the_trailers_waits_for_it() {
    if !b4_is_here() {
        return;
    }
    let (repo, scratch, mut session) = offered();

    session.press(b"y");
    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        repository::said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "b4 was not cut short"
    );
    assert!(nothing_left(&scratch));
}

#[test]
fn a_b4_that_added_nothing_is_heard_of_once_the_workbench_ends() {
    if !b4_is_here() {
        return;
    }
    let (repo, scratch, mut session) = offered();
    // b4 works only on a work tree without uncommitted changes: by the time it is let to
    // add the trailers, this one has some.
    std::fs::write(repo.path().join("a.c"), "int a;\n").expect("a change not committed");
    session.press(b"y");
    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        ended.shown.contains("without uncommitted changes"),
        "why b4 added nothing is said after the workbench ended:\n{}",
        ended.shown
    );
    assert!(!repository::said_of(repo.path(), "b4/probe").contains(REVIEWED));
    assert!(nothing_left(&scratch));
}

#[test]
fn a_signal_with_the_box_of_trailers_up_takes_the_mailbox_with_it() {
    if !b4_is_here() {
        return;
    }
    let (repo, scratch, session) = offered();
    let pid = session
        .child
        .process_id()
        .expect("the interface has a process");
    let sent = Command::new("sh")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status();
    assert!(sent.expect("the signal is sent").success());

    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 143, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        !repository::said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "nothing was said so"
    );
    assert!(
        nothing_left(&scratch),
        "the mailbox b4 read goes with the workbench"
    );
}

/// A `b4` ahead of the real one on the path that, asked about `word`, says nothing for
/// `seconds` and then fails: the asking is still going on when a session ends.
#[allow(clippy::expect_used)]
fn slow_b4(word: &str, seconds: u64) -> TempDir {
    let real = real_b4();
    let dir = tempfile::tempdir().expect("a directory");
    let shim = dir.path().join("b4");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\ncase \" $* \" in *' {word} '*) sleep {seconds}; exit 1;; esac\nexec '{}' \"$@\"\n",
            real.display()
        ),
    )
    .expect("the shim is written");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("the shim runs");
    dir
}

/// The `b4` installed here, by its path.
#[allow(clippy::expect_used)]
fn real_b4() -> std::path::PathBuf {
    std::env::var_os("PATH")
        .expect("a path")
        .to_string_lossy()
        .split(':')
        .map(|dir| Path::new(dir).join("b4"))
        .find(|b4| b4.is_file())
        .expect("b4 is installed")
}

/// A `b4` ahead of the real one on the path that, asked to write the messages out, says so in
/// the file `asked`; once the file `hold` is there, it goes on only when the file `release`
/// is: the messages are still to be written while the work tree is dealt with elsewhere. Kept
/// so that it is there as long as b4 runs.
#[allow(clippy::expect_used)]
fn b4_held_before_writing(asked: &Path, hold: &Path, release: &Path) -> TempDir {
    let real = real_b4();
    let dir = tempfile::tempdir().expect("a directory");
    let shim = dir.path().join("b4");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\ncase \" $* \" in *' -o '*) touch '{}'; if [ -e '{}' ]; then while [ ! -e '{}' ]; do sleep 0.05; done; fi;; esac\nexec '{}' \"$@\"\n",
            asked.display(),
            hold.display(),
            release.display(),
            real.display()
        ),
    )
    .expect("the shim is written");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).expect("the shim runs");
    dir
}

/// The directory of what is said of b4, kept as long as b4 runs; the file in it that says b4
/// was asked to write the messages out; the file that has b4 held from then on; the file that
/// lets it go on; and the `b4` held so.
#[allow(clippy::expect_used)]
fn held_b4() -> (
    TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
    TempDir,
) {
    let room = tempfile::tempdir().expect("a place for what is said of b4");
    let asked = room.path().join("asked");
    let hold = room.path().join("hold");
    let release = room.path().join("release");
    let held = b4_held_before_writing(&asked, &hold, &release);
    (room, asked, hold, release, held)
}

/// Waits until b4 says it was asked to write the messages out, where it is held.
#[allow(clippy::expect_used)]
fn until_b4_is_asked_to_write(asked: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !asked.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(asked.exists(), "b4 was asked to write the messages out");
}

/// The workbench with b4 asked about the trailers, and not answered yet. What comes back is
/// what `slow_b4` made, the directory the mailbox b4 reads is written to, and the session.
#[allow(clippy::expect_used)]
fn asking() -> (TempDir, TempDir, Session) {
    let slow = slow_b4("trailers", 15);
    let scratch = tempfile::tempdir().expect("a directory for what is written out");
    let path = format!(
        "{}:{}",
        slow.path().display(),
        std::env::var("PATH").expect("a path")
    );
    let (_home, _repo, mut session) = workbench(&scratch, &[("PATH", &path)]);
    session.press(b"T");
    assert!(
        session.shows("asking b4 about the trailers"),
        "b4 is being asked:\n{}",
        screen(&session)
    );
    // The mailbox is written out before b4 is asked, and is there while b4 reads it.
    assert!(
        !nothing_left(&scratch),
        "the mailbox for b4 is written before b4 is asked"
    );
    (slow, scratch, session)
}

#[test]
fn quitting_while_b4_is_still_asked_about_the_trailers_takes_the_mailbox_with_it() {
    if !b4_is_here() {
        return;
    }
    let (_slow, scratch, mut session) = asking();

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        !ended.shown.contains("y adds them"),
        "b4 had not answered:\n{}",
        ended.shown
    );
    assert!(
        nothing_left(&scratch),
        "the mailbox b4 read goes with the workbench, b4 not done with asking"
    );
}

#[test]
fn a_signal_while_b4_is_still_asked_about_the_trailers_takes_the_mailbox_with_it() {
    if !b4_is_here() {
        return;
    }
    let (_slow, scratch, session) = asking();
    let pid = session
        .child
        .process_id()
        .expect("the interface has a process");
    let sent = Command::new("sh")
        .args(["-c", &format!("kill -TERM {pid}")])
        .status();
    assert!(sent.expect("the signal is sent").success());

    let ended = session.end(LEAVES_THE_SCREEN);

    assert_eq!(ended.code, 143, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        nothing_left(&scratch),
        "the mailbox b4 read goes with the workbench, b4 not done with asking"
    );
}

/// The cover letter as b4 writes it before anything was sent, going to `recipients`.
fn letter(recipients: &[&str]) -> String {
    let mut letter = String::from("frobnicator: check the return value\n\nA series.\n\n");
    for recipient in recipients {
        letter.push_str(recipient);
        letter.push('\n');
    }
    if !recipients.is_empty() {
        letter.push('\n');
    }
    letter.push_str(
        "--- b4-submit-tracking ---\n\
         # This section is used internally by b4 prep for tracking purposes.\n\
         {\n  \"series\": {\n    \"revision\": 1,\n    \
         \"change-id\": \"20261207-frobnicator-dfecd3601f64\",\n    \"prefixes\": []\n  }\n}\n",
    );
    letter
}

/// The cover letter of another series, as b4 keeps it: it has somewhere to go.
const ANOTHER: &str = "frobnicator: another thing

Another series.

To: Series List <series@example.org>

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 1,
    \"change-id\": \"20261207-frobnicator-0123456789ab\",
    \"prefixes\": []
  }
}
";

/// Another series b4 manages in the repository, on `b4/another`: a cover letter and a patch,
/// from where `main` stands. The branch checked out when this began is left checked out.
#[allow(clippy::expect_used)]
fn another_series(repo: &Path) {
    let here = said_in(repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    said_in(repo, &["checkout", "-q", "main"]);
    said_in(repo, &["checkout", "-q", "-b", "b4/another"]);
    std::fs::write(repo.join("cover.txt"), ANOTHER).expect("the letter is written");
    said_in(repo, &["commit", "-q", "--allow-empty", "-F", "cover.txt"]);
    std::fs::remove_file(repo.join("cover.txt")).expect("the letter leaves nothing behind");
    std::fs::write(
        repo.join("a.c"),
        "\tint ret = frob_disable(f);\n\tif (ret)\n\t\treturn ret;\n\treturn 0;\n}\n",
    )
    .expect("a.c is changed");
    said_in(repo, &["commit", "-q", "-am", "frobnicator: another thing"]);
    said_in(repo, &["checkout", "-q", here.trim_end()]);
}

/// What git said in `dir` of `args`, which ran well.
#[allow(clippy::expect_used)]
fn said_in(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {} was refused: {}{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A checker of the test's own, outside any repository: it says `said` of a patch that calls
/// `frob_enable`, and nothing of any other. Kept so that it is there as long as b4 runs it.
#[allow(clippy::expect_used)]
fn checker(said: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("a place for the checker");
    let script = dir.path().join("check");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh
# Says of a patch what checkpatch would of it.
patch=$(cat)
case \"$patch\" in
*\"frob_enable\"*)
\techo '{said}'
\t;;
esac
"
        ),
    )
    .expect("the checker is written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("the checker can be run");
    dir
}

/// An editor of the test's own: it writes down how it was called into `notes`, and makes the
/// first line of the file it was opened on what the checker would have it.
#[allow(clippy::expect_used)]
fn editor_at(notes: &Path) -> std::path::PathBuf {
    let script = notes.join("editor");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh
# Says how the editor was called, and makes the first line what the checker would have it.
printf '%s\\n' \"$@\" > '{}/saw'
sed -i '1s/.*/\\tint ret = 0;/' \"$2\"
",
            notes.display()
        ),
    )
    .expect("the editor is written");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("the editor can be run");
    script
}

/// The workbench on the series of `repo`, which sent nothing yet: with a home and a scratch
/// directory of the test's own — the latter is `TMPDIR`, where what b4 writes out goes — and
/// with `more` in its surroundings. What comes back is the scratch directory and the session,
/// once the page is up.
#[allow(clippy::expect_used)]
fn unsent(repo: &TempDir, more: &[(&str, &str)]) -> (TempDir, Session) {
    unsent_in(repo, &[], more, None)
}

/// The same, started with `args` on the command line, and with the workbench's standard input
/// fed from the file `input`, as a shell's `<` leaves it: the keys come from the terminal all
/// the same.
#[allow(clippy::expect_used)]
fn unsent_in(
    repo: &TempDir,
    args: &[&str],
    more: &[(&str, &str)],
    input: Option<std::path::PathBuf>,
) -> (TempDir, Session) {
    let home = tempfile::tempdir().expect("a home");
    let scratch = tempfile::tempdir().expect("a directory for what is written out");
    let mut around = surroundings("http://127.0.0.1:9", home.path().to_str().expect("text"));
    around.push(("TMPDIR", scratch.path().display().to_string()));
    let env = around
        .iter()
        .map(|(name, value)| (String::from(*name), value.clone()))
        .chain(
            more.iter()
                .map(|(name, value)| (String::from(*name), String::from(*value))),
        )
        .collect::<Vec<_>>();
    let mut session = Session::started(args, input, Some((repo.path(), &env)));
    // b4 and loreroll write under the home while the workbench runs: it goes with the session.
    session.kept.push(home);
    assert!(
        session.shows_all(&["has not been sent yet"]),
        "the workbench is up:\n{}",
        screen(&session)
    );
    (scratch, session)
}

/// The action bar once b4 answered and the panel waits for a key, on every tab.
const SETTLED_ON_THE_PANEL: &str = "Tab switch · Enter select · r refresh · ? commands · Esc back";

/// What the terminal is told to keep of `text`.
fn copied(text: &str) -> String {
    format!(
        "\x1b]52;c;{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
}

#[test]
fn a_finding_is_fixed_in_the_editor_at_its_line_and_the_checker_is_asked_again() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repository::repo(&letter(&[]), true);
    repository::checkout(repo.path(), "b4/probe");
    let checker = checker("a.c:1: ERROR: frob_enable is not to be called");
    said_in(
        repo.path(),
        &[
            "config",
            "b4.prep-perpatch-check-cmd",
            &checker.path().join("check").display().to_string(),
        ],
    );
    let notes = tempfile::tempdir().expect("a directory for the editor's notes");
    let editor = editor_at(notes.path());
    let (_scratch, mut session) = unsent(&repo, &[("EDITOR", editor.to_str().expect("text"))]);

    // The panel says what the checker said of the patch, and where.
    session.press(b"p");
    assert!(
        session.shows_all(&[
            "before sending b4/probe",
            "check: a.c:1: ERROR: frob_enable is not to be called",
            "1 error",
        ]),
        "the panel says what the checker said:\n{}",
        screen(&session)
    );

    // Enter opens the editor on that line, in the patch as the checker saw it. What the
    // editor left is folded into the patch, and the checker is asked again.
    session.press(b"\r");
    assert!(
        session.shows_all(&["the patch is as the editor left it."]),
        "the patch is taken as the editor left it:\n{}",
        screen(&session)
    );
    assert!(
        session.comes_to(&["1 patch passed"], &["ERROR: frob_enable"]),
        "the patch passes now:\n{}",
        screen(&session)
    );
    assert!(
        session.shows("loreroll: fold what the editor changed"),
        "the terminal is told what is done to the branch meanwhile"
    );
    let saw = std::fs::read_to_string(notes.path().join("saw"))
        .expect("the editor said how it was called");
    assert_eq!(saw, format!("+1\n{}\n", repo.path().join("a.c").display()));
    let file = said_in(repo.path(), &["show", "b4/probe:a.c"]);
    assert!(
        file.contains("\tint ret = 0;") && !file.contains("frob_enable"),
        "{file}"
    );
    assert_eq!(
        said_in(repo.path(), &["status", "--short", "--branch"]).trim(),
        "## b4/probe",
        "the branch is checked out again, with nothing left over"
    );

    // The panel goes with q; the next q ends the workbench.
    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn the_cover_letter_says_whom_it_goes_to_and_is_taken_as_marked() {
    if !b4_is_here() {
        return;
    }
    let repo = repository::repo(
        &letter(&[
            "To: Alice Maintainer <alice@example.org>",
            "Cc: List <list@example.org>",
        ]),
        true,
    );
    repository::checkout(repo.path(), "b4/probe");
    let (scratch, mut session) = unsent(&repo, &[]);

    // The panel's tab of the cover letter says whom the letter goes to, all kept.
    session.press(b"p");
    assert!(
        session.comes_to(&[SETTLED_ON_THE_PANEL], &["checking the patches with b4"]),
        "b4 did not answer:\n{}",
        screen(&session)
    );
    session.press(b"\t");
    assert!(
        session.shows_all(&[
            "[x] To: Alice Maintainer <alice@example.org>",
            "[x] Cc: List <list@example.org>",
        ]),
        "the letter's recipients are marked as kept:\n{}",
        screen(&session)
    );

    // Space drops the one under the mark; Enter has b4 take the letter as marked.
    session.press(b" ");
    assert!(
        session.shows_all(&["[ ] To: Alice Maintainer <alice@example.org>"]),
        "{}",
        screen(&session)
    );
    session.press(b"\r");
    assert!(
        session.shows_all(&["the cover letter is written as marked."]),
        "b4 took the letter:\n{}",
        screen(&session)
    );
    assert!(
        session.comes_to(
            &["[x] Cc: List <list@example.org>"],
            &["asking b4 and the archive about the series", "To: Alice",]
        ),
        "the series is read again, with the letter as it goes out now:\n{}",
        screen(&session)
    );
    let commits = said_in(repo.path(), &["log", "--format=%B", "b4/probe"]);
    assert!(
        commits.contains("Cc: List <list@example.org>") && !commits.contains("To: Alice"),
        "{commits}"
    );
    assert_eq!(
        said_in(repo.path(), &["rev-list", "--count", "main..b4/probe"]).trim(),
        "2",
        "the cover letter and the patch are the series still"
    );
    assert_eq!(
        said_in(repo.path(), &["status", "--short", "--branch"]).trim(),
        "## b4/probe"
    );

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        nothing_left(&scratch),
        "the draft of the letter goes with the work that took it"
    );
}

/// The workbench on the series that has somewhere to go, with what would go out written out
/// without a signature and the panel on that tab: with no key to sign with, b4 wrote nothing
/// until `S` had it not sign. What comes back is the repository, the scratch directory, and
/// the session.
#[allow(clippy::expect_used)]
fn written_out() -> (TempDir, TempDir, Session) {
    let repo = repository::repo(&letter(&["To: Series List <series@example.org>"]), true);
    repository::checkout(repo.path(), "b4/probe");
    // The series has somewhere to go, so that b4 comes to its own question.
    said_in(
        repo.path(),
        &[
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ],
    );
    let (scratch, mut session) = unsent(&repo, &[]);
    session.press(b"p");
    session.press(b"\t");
    session.press(b"\t");
    assert!(
        session.shows_all(&[
            "b4 wrote nothing:",
            "S has b4 not sign",
            SETTLED_ON_THE_PANEL,
        ]),
        "b4 could not sign:\n{}",
        screen(&session)
    );
    session.press(b"S");
    assert!(
        session.shows_all(&[
            "1 message as they would go out",
            "0001-frobnicator-check-the-return-value.eml",
            "to: Series List <series@example.org>",
        ]),
        "the messages are listed:\n{}",
        screen(&session)
    );
    (repo, scratch, session)
}

#[test]
fn what_would_go_out_is_written_out_and_looked_over_before_anything_is_asked() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, scratch, mut session) = written_out();
    let tags = || said_in(repo.path(), &["tag", "-l"]);

    // Enter shows a message as b4 wrote it. Longer than the box, it scrolls with j and k;
    // whom it goes to, over it, and the keys, under it, stay.
    session.press(b"\r");
    assert!(
        session.shows_all(&[
            "From: Probe <probe@example.org>",
            "Subject: ",
            "frobnicator: check the return value",
        ]),
        "the message is on the screen as b4 wrote it:\n{}",
        screen(&session)
    );
    for _ in 0..60 {
        session.press(b"j");
    }
    assert!(
        session.comes_to(
            &["Enter back", "to: Series List <series@example.org>"],
            &["From: Probe <probe@example.org>"],
        ),
        "the message scrolled past its first lines, and what stays over and under it did not:\n{}",
        screen(&session)
    );
    for _ in 0..60 {
        session.press(b"k");
    }
    assert!(
        session.shows_all(&["From: Probe <probe@example.org>", "Enter back"]),
        "back at its first lines:\n{}",
        screen(&session)
    );
    session.press(b"\r");
    assert!(
        session.comes_to(&["1 message as they would go out"], &["From: Probe"]),
        "the list again:\n{}",
        screen(&session)
    );

    // s asks whether anything goes out, with you alone under the mark; c copies that command.
    session.press(b"s");
    assert!(
        session.shows_all(&[
            "what would go out for b4/probe, and to whom:",
            "to you alone  b4 send --reflect --no-sign",
            "to everyone   b4 send --no-sign",
        ]),
        "the box asks whether, and to whom:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"c");
    assert!(
        session.shows(&copied("b4 send --reflect --no-sign")),
        "the command under the mark is copied through the terminal"
    );

    // Tab moves the mark to everyone: that is the command copied then.
    session.press(b"\t");
    session.press(b"c");
    assert!(
        session.shows(&copied("b4 send --no-sign")),
        "the command under the mark is copied through the terminal"
    );

    // One yes is not enough: n sends nothing, and b4 is not asked.
    session.press(b"y");
    assert!(
        session.shows_all(&["y once more sends it"]),
        "the box asks once more:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"n");
    assert!(
        session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
        "the box is gone:\n{}",
        screen(&session)
    );
    assert!(tags().is_empty(), "nothing was sent");

    // A second yes has b4 send before the person, where b4 asks once more itself. A break
    // typed there is b4's: the workbench goes on, and nothing was sent.
    session.press(b"s");
    assert!(
        session.shows_all(&["and to whom:"]),
        "the box asks:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"y");
    assert!(
        session.shows_all(&["y once more sends it"]),
        "the box asks once more:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"y");
    assert!(
        session.shows("Ctrl-C to abort"),
        "b4 asks once more on the terminal:\n{}",
        screen(&session)
    );
    // The screen was left, and the handoff said on the terminal, before b4 asks.
    let shown = session
        .shown
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert!(
        hands_over_before_asking(&shown, "b4/probe", "b4 send --reflect --no-sign"),
        "b4 is asked after the handoff:\n{shown}"
    );
    session.press(b"\x03");
    assert!(
        session.shows_all(&["`b4 send --reflect --no-sign` in "]),
        "the panel is back, and says how b4 ended:\n{}",
        screen(&session)
    );
    assert!(tags().is_empty(), "nothing was sent");
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the work that wrote it"
    );

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn keys_typed_ahead_of_the_question_of_sending_are_dropped_and_not_answered() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _scratch, mut session) = written_out();
    let tags = || said_in(repo.path(), &["tag", "-l"]);
    let asks_once = |session: &mut Session| {
        assert!(
            !session.ends_or_shows(Duration::from_millis(700), "Ctrl-C to abort"),
            "b4 was asked to send:\n{}",
            screen(session)
        );
        assert!(
            session.comes_to(&["y says yes", "y continue"], &["y once more sends it"]),
            "the box asks once, and not once more:\n{}",
            screen(session)
        );
    };

    // s and the yeses after it, typed in one burst: the box is drawn first, and what was
    // typed ahead of it is dropped. It asks once, and b4 is not asked to send.
    for burst in [&b"sy"[..], b"syy", b"syyy"] {
        session.press(burst);
        assert!(
            session.shows_all(&["y says yes", "and to whom:", "y continue"]),
            "the box asks:\n{}",
            screen(&session)
        );
        asks_once(&mut session);
        session.press(b"\x1b");
        assert!(
            session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
            "the box is gone:\n{}",
            screen(&session)
        );
    }

    // The same of yeses that come a moment after the box was drawn, as from a terminal
    // that lags behind the keyboard.
    session.press(b"s");
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(20));
        session.press(b"y");
    }
    assert!(
        session.shows_all(&["and to whom:"]),
        "the box asks:\n{}",
        screen(&session)
    );
    asks_once(&mut session);
    session.press(b"\x1b");
    assert!(
        session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
        "the box is gone:\n{}",
        screen(&session)
    );
    assert!(tags().is_empty(), "nothing was sent");

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn the_commands_are_shown_over_the_question_of_sending_and_a_yes_is_never_said_from_there() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _scratch, mut session) = written_out();
    let tags = || said_in(repo.path(), &["tag", "-l"]);
    // How the commands say of the yes that it is not said from there.
    const BY_KEY_ALONE: &str = "key alone, and not from here";
    const SHOWN: &str = " commands · sending b4/probe ";

    session.press(b"s");
    assert!(
        session.shows_all(&["and to whom:", "to you alone  b4 send --reflect --no-sign"]),
        "the box asks:\n{}",
        screen(&session)
    );
    session.looked_over();
    // ? shows the commands over the box, which stands as it was.
    session.press(b"?");
    assert!(
        session.shows_all(&[
            SHOWN,
            "says yes; said once more, it sends",
            BY_KEY_ALONE,
            "j/k move · Enter do · Esc close",
        ]),
        "the commands are shown over the box:\n{}",
        screen(&session)
    );
    // The mark goes to the yes, and Enter there does nothing: it is said by its key alone,
    // and the commands stay. Nor is a yes typed there a yes to sending.
    session.press(b"k");
    session.press(b"\r");
    session.press(b"y");
    assert!(
        session.comes_to(&[SHOWN, BY_KEY_ALONE], &["y once more sends it"]),
        "nothing was run, and the commands stay:\n{}",
        screen(&session)
    );
    // Esc closes the commands, and not the question: it asks as before.
    session.press(b"\x1b");
    assert!(
        session.comes_to(
            &["y says yes to sending it", "and to whom:"],
            &["commands · sending b4/probe"]
        ),
        "back on the box, which asks as before:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"\x1b");
    assert!(
        session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
        "the box is gone:\n{}",
        screen(&session)
    );
    assert!(tags().is_empty(), "nothing was sent");

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn on_a_small_terminal_the_question_of_sending_keeps_its_targets_and_how_to_leave_in_view() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (_repo, _scratch, mut session) = written_out();
    for (rows, cols) in [(20, 70), (18, 60), (16, 60)] {
        session
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("the window is resized");
        session.press(b"s");
        assert!(
            session.shows_all(&[
                " sending b4/probe · --no-sign ",
                "1 patch, 1 message",
                "to: Series List <series@example.org>",
                "what would go out for b4/probe, and to whom:",
                "to you alone  b4 send --reflect --no-sign",
                "to everyone   b4 send --no-sign",
                "y says yes to sending it to you alone",
                "b4 asks once more on the terminal before",
                "y continue",
                "Tab change target",
                "c copy command",
                "Esc cancel",
            ]),
            "on {cols}x{rows}:\n{}",
            screen(&session)
        );
        session.looked_over();
        session.press(b"y");
        assert!(
            session.shows_all(&[
                "y once more sends it to you alone",
                "y send to you alone",
                "n cancel",
            ]),
            "asked once more on {cols}x{rows}:\n{}",
            screen(&session)
        );
        session.looked_over();
        session.press(b"n");
        assert!(
            session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
            "the box is gone:\n{}",
            screen(&session)
        );
    }

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn a_key_said_right_after_the_window_changed_is_answered_every_time() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (_repo, _scratch, mut session) = written_out();
    // Tab takes the panel round: the checker's findings, the cover letter, what would go out.
    // Each is said right after the window changed by a column, as one does who tilts the
    // window and goes on reading the keys.
    const TITLES: [&str; 3] = [
        "the checker's findings (1/3)",
        "the cover letter (2/3)",
        "what would go out (3/3)",
    ];
    let mut tab = 2;
    for round in 0..80 {
        let cols = if round % 2 == 0 { 99 } else { 100 };
        session
            .master
            .resize(PtySize {
                rows: 24,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("the window is resized");
        session.press(b"\t");
        tab = (tab + 1) % TITLES.len();
        assert!(
            session.shows_all(&[TITLES[tab]]),
            "round {round}, on a window {cols} wide: the Tab said right after the window changed is answered:\n{}",
            screen(&session)
        );
    }

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn quitting_while_b4_is_still_writing_the_messages_out_waits_for_it_and_leaves_nothing() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let slow = slow_b4("send", 3);
    let path = format!(
        "{}:{}",
        slow.path().display(),
        std::env::var("PATH").expect("a path")
    );
    let repo = repository::repo(&letter(&["To: Series List <series@example.org>"]), true);
    repository::checkout(repo.path(), "b4/probe");
    let (scratch, mut session) = unsent(&repo, &[("PATH", &path)]);

    // The tab of what would go out has b4 write the messages out, into a room that is there
    // while b4 writes.
    session.press(b"p");
    session.press(b"\t");
    session.press(b"\t");
    assert!(
        session.shows_all(&["b4 is writing the messages out"]),
        "b4 is writing:\n{}",
        screen(&session)
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while nothing_left(&scratch) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !nothing_left(&scratch),
        "the room b4 writes into is there while it writes"
    );

    // The workbench ends only once b4 ended: the room goes with the work that made it.
    session.press(b"q");
    session.press(b"q");
    let quitting = Instant::now();
    let ended = session.end(LEAVES_THE_SCREEN);
    assert!(
        quitting.elapsed() >= Duration::from_secs(2),
        "the workbench waited for b4: {} ms; it ended with {}:\n{}",
        quitting.elapsed().as_millis(),
        ended.code,
        ended.shown
    );
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(
        nothing_left(&scratch),
        "the room b4 wrote into goes with the workbench"
    );
}

#[test]
fn b4_is_answered_on_the_terminal_when_the_workbench_reads_its_standard_input_from_somewhere_else()
{
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repository::repo(&letter(&["To: Series List <series@example.org>"]), true);
    repository::checkout(repo.path(), "b4/probe");
    // The series has somewhere to go, so that b4 comes to its own question.
    said_in(
        repo.path(),
        &[
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ],
    );
    let tags = || said_in(repo.path(), &["tag", "-l"]);
    // As a shell starts it, `< /dev/null`: the keys come from the terminal all the same.
    let (scratch, mut session) =
        unsent_in(&repo, &[], &[], Some(std::path::PathBuf::from("/dev/null")));
    session.press(b"p");
    session.press(b"\t");
    session.press(b"\t");
    assert!(
        session.shows_all(&["b4 wrote nothing:", "S has b4 not sign"]),
        "b4 could not sign:\n{}",
        screen(&session)
    );
    session.press(b"S");
    assert!(
        session.shows_all(&[
            "1 message as they would go out",
            "0001-frobnicator-check-the-return-value.eml",
        ]),
        "the messages are listed:\n{}",
        screen(&session)
    );

    // The second yes has b4 send from the terminal, where it asks once more. It waits for the
    // answer there: on a standard input at its end it would have read nothing, and ended at
    // once.
    session.press(b"s");
    assert!(
        session.shows_all(&["and to whom:"]),
        "the box asks:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"y");
    assert!(
        session.shows_all(&["y once more sends it"]),
        "the box asks once more:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"y");
    assert!(
        session.shows("Ctrl-C to abort"),
        "b4 asks once more on the terminal:\n{}",
        screen(&session)
    );
    thread::sleep(Duration::from_millis(1500));
    assert!(
        session.comes_to(
            &["Ctrl-C to abort"],
            &["Traceback", "`b4 send --reflect --no-sign` in "]
        ),
        "b4 waits for what the terminal says:\n{}",
        screen(&session)
    );
    session.press(b"\x03");
    assert!(
        session.shows_all(&["`b4 send --reflect --no-sign` in "]),
        "the panel is back, and says how b4 ended:\n{}",
        screen(&session)
    );
    assert!(tags().is_empty(), "nothing was sent");
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the work that wrote it"
    );

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}

#[test]
fn a_state_file_that_cannot_be_opened_is_said_before_the_terminal_is_taken() {
    let repo = repository::repo(repository::COVER_UNSENT, false);
    let home = tempfile::tempdir().expect("a home");
    let broken = tempfile::tempdir().expect("a state directory");
    let state = broken.path().join("loreroll");
    std::fs::create_dir_all(&state).expect("the directory is made");
    std::fs::write(state.join("loreroll.db"), b"not a state file").expect("the file is written");
    let home = home.path().to_str().expect("text");
    let mut surroundings = surroundings("http://127.0.0.1:9", home);
    surroundings.push(("XDG_STATE_HOME", broken.path().display().to_string()));
    let surroundings = surroundings
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect::<Vec<_>>();
    let session = Session::in_dir(repo.path(), &surroundings);

    assert!(
        session.shows("loreroll.db"),
        "the refusal is on the terminal:\n{}",
        screen(&session)
    );
    let ended = session.end("");

    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(
        !ended.shown.contains(ENTERS_THE_SCREEN),
        "the terminal was never taken"
    );
    assert!(ended.terminal_is_as_it_was);
}

/// The program with these arguments on a terminal nothing else uses, started in `dir` with
/// nothing of the test's own environment but `env`.
#[allow(clippy::expect_used)]
fn asked_in(dir: &Path, args: &[&str], env: &[(&str, String)]) -> Session {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(name, value)| (String::from(*name), value.clone()))
        .collect();
    Session::started(args, None, Some((dir, &env)))
}

/// A repository whose series has somewhere to go, so that b4 comes to its own question, with
/// what a session of the command line's `send` needs around it: the repository, a home, a
/// directory for what is written out, and the environment of the session.
#[allow(clippy::expect_used)]
fn about_to_send() -> (TempDir, TempDir, TempDir, Vec<(&'static str, String)>) {
    let repo = repository::repo(repository::COVER_UNSENT, true);
    repository::checkout(repo.path(), "b4/probe");
    let configured = Command::new("git")
        .args([
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ])
        .current_dir(repo.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git runs");
    assert!(configured.success());
    let home = tempfile::tempdir().expect("a home");
    let scratch = tempfile::tempdir().expect("a directory for what is written out");
    let surroundings = vec![
        ("HOME", home.path().display().to_string()),
        ("TMPDIR", scratch.path().display().to_string()),
        ("GIT_CONFIG_GLOBAL", String::from("/dev/null")),
        ("GIT_CONFIG_NOSYSTEM", String::from("1")),
    ];
    (repo, home, scratch, surroundings)
}

/// The tags of the repository: one for each version b4 sent.
#[allow(clippy::expect_used)]
fn versions_sent(repo: &Path) -> Vec<u8> {
    let output = Command::new("git")
        .args(["tag", "-l"])
        .current_dir(repo)
        .output()
        .expect("git runs");
    assert!(output.status.success());
    output.stdout
}

/// Whether the command has written the series out, spelled the command, and asks whether to
/// send.
fn asks_whether_to_send(session: &Session) -> bool {
    session.shows("Send? [y/N] ") && session.shows("b4 send --reflect --no-sign")
}

/// Whether what the terminal was told hands the series over to b4 on the main terminal
/// before b4's own question: the screen left first, then the branch, the whole command, and
/// whose a break is there.
fn hands_over_before_asking(shown: &str, branch: &str, command: &str) -> bool {
    let last = |text: &str| shown.rfind(text);
    let Some(hands) = last(&format!("loreroll hands {branch} over to b4, which runs:")) else {
        return false;
    };
    let Some(asks) = shown[hands..].find("Ctrl-C to abort").map(|at| hands + at) else {
        return false;
    };
    let said = &shown[hands..asks];
    said.contains(command)
        && said.contains("b4 is asking below · Ctrl-C belongs to b4")
        && last(LEAVES_THE_SCREEN).is_some_and(|left| left < hands)
}

#[test]
fn sending_is_asked_of_the_terminal_first_and_b4_asks_once_more() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _home, scratch, surroundings) = about_to_send();

    // Answered no: nothing was sent, and b4 was not asked anything.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign"],
        &surroundings,
    );
    assert!(
        asks_whether_to_send(&session),
        "the terminal is asked first, the command spelled:\n{}",
        screen(&session)
    );
    session.press(b"n\n");
    let ended = session.end("nothing was sent");
    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(
        !ended.shown.contains("Ctrl-C to abort"),
        "b4 was asked nothing:\n{}",
        ended.shown
    );
    assert!(ended.terminal_is_as_it_was);
    assert!(versions_sent(repo.path()).is_empty());
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the command that wrote it"
    );

    // Answered yes: b4 runs, and asks once more before anything leaves. Said no there too.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    session.press(b"y\n");
    assert!(
        session.shows("Ctrl-C to abort"),
        "b4 asks once more before anything leaves:\n{}",
        screen(&session)
    );
    session.press(b"\x03");
    let ended = session.end("");

    // The break is b4's: the command ends as on a break of its own, and what was written out
    // went with it.
    assert_eq!(ended.code, 130, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the command, cut short as it was"
    );

    // A break typed at the question of the command's own ends it the same way.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    session.press(b"\x03");
    let ended = session.end("");
    assert_eq!(ended.code, 130, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the command, cut short as it was"
    );
}

/// What git says of `args`, run in the repository as from another terminal while the command
/// waits: refused by nothing.
#[allow(clippy::expect_used)]
fn said_outside(repo: &Path, args: &[&str]) {
    let said = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        said.status.success(),
        "git {} was refused: {}",
        args.join(" "),
        String::from_utf8_lossy(&said.stderr)
    );
}

/// How a session of `send` ends with nothing sent, saying `why`: the command's own refusal,
/// the exit code 1, b4 asked to send nothing, no version tagged and what was written out
/// gone. Should the command let b4 come to its own question, that is answered with a break:
/// the assertions fail then, and nothing is sent all the same.
#[allow(clippy::expect_used)]
fn nothing_sent(mut session: Session, repo: &Path, scratch: &TempDir, why: &str) {
    if session.ends_or_shows(Duration::from_secs(20), "Ctrl-C to abort") {
        session.press(b"\x03");
    }
    let ended = session.end(&format!("nothing was sent: {why}"));
    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(
        !ended.shown.contains("Ctrl-C to abort"),
        "b4 was asked to send nothing:\n{}",
        ended.shown
    );
    assert!(ended.terminal_is_as_it_was);
    assert!(versions_sent(repo).is_empty(), "no version was sent");
    assert!(
        nothing_left(scratch),
        "what was written out goes with the command that wrote it"
    );
}

#[test]
fn nothing_is_sent_for_a_series_that_moved_on_while_the_question_stood() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _home, scratch, surroundings) = about_to_send();

    // A commit lands on the branch while the question stands, as from another terminal.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    said_outside(
        repo.path(),
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "probe: one more thing",
        ],
    );
    session.press(b"y\n");
    nothing_sent(
        session,
        repo.path(),
        &scratch,
        "the series changed since b4 wrote the messages out",
    );

    // A change is left in the work tree while the question stands.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    std::fs::write(repo.path().join("a.c"), "changed, not committed\n").expect("a.c is changed");
    session.press(b"y\n");
    nothing_sent(
        session,
        repo.path(),
        &scratch,
        "the work tree of `b4/probe` has changes not committed since b4 wrote the messages out",
    );
}

#[test]
fn nothing_is_sent_of_a_work_tree_switched_to_another_branch_or_to_none_while_the_question_stood() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _home, scratch, surroundings) = about_to_send();
    // Another branch, with a series of its own on it: b4 sends whichever branch the work tree
    // has checked out, and what would go out of it was written out by no one.
    said_outside(repo.path(), &["checkout", "-q", "-b", "b4/another"]);
    said_outside(
        repo.path(),
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "probe: another series",
        ],
    );
    said_outside(repo.path(), &["checkout", "-q", "b4/probe"]);

    // The work tree is switched to it while the question stands, cleanly: the branch as it
    // was, and nothing uncommitted. The series is named, for the other was committed to last.
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign", "b4/probe"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    said_outside(repo.path(), &["checkout", "-q", "b4/another"]);
    session.press(b"y\n");
    nothing_sent(
        session,
        repo.path(),
        &scratch,
        "the work tree has `b4/another` checked out since b4 wrote the messages out, and not `b4/probe`",
    );

    // Detached at the very commit of the branch while the question stands: no branch is
    // checked out.
    said_outside(repo.path(), &["checkout", "-q", "b4/probe"]);
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign", "b4/probe"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    said_outside(repo.path(), &["checkout", "-q", "--detach"]);
    session.press(b"y\n");
    nothing_sent(
        session,
        repo.path(),
        &scratch,
        "the work tree has no branch checked out since b4 wrote the messages out: HEAD is detached",
    );
}

#[test]
fn what_b4_wrote_with_the_work_tree_switched_meanwhile_is_no_preview_and_sends_nothing_once_switched_back()
 {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let (repo, _home, scratch, mut surroundings) = about_to_send();
    another_series(repo.path());
    let (_room, asked, hold, release, held) = held_b4();
    surroundings.push((
        "PATH",
        format!(
            "{}:{}",
            held.path().display(),
            std::env::var("PATH").expect("a path")
        ),
    ));

    // b4 is asked to write the messages out, and held before it does.
    std::fs::write(&hold, b"").expect("b4 is held from now on");
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign", "b4/probe"],
        &surroundings,
    );
    until_b4_is_asked_to_write(&asked);

    // Meanwhile the work tree is switched to the other series, as from another terminal, and
    // b4 is let go: what it wrote is of that one, no preview of this. Nothing is asked of
    // anyone, and the command ends with its refusal.
    said_outside(repo.path(), &["checkout", "-q", "b4/another"]);
    std::fs::write(&release, b"").expect("b4 is let go");
    assert!(
        !session.ends_or_shows(Duration::from_secs(20), "Send? [y/N] "),
        "nothing is asked of what b4 wrote with the work tree elsewhere:\n{}",
        screen(&session)
    );
    let ended = session.end("the work tree has `b4/another` checked out, and not `b4/probe`");
    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(
        !ended.shown.contains("Ctrl-C to abort"),
        "b4 was asked to send nothing:\n{}",
        ended.shown
    );
    assert!(ended.terminal_is_as_it_was);
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");
    assert!(
        nothing_left(&scratch),
        "what b4 wrote of the other series goes with the command that would not have it"
    );

    // Switched back, the refused messages are nothing to send from: the next run has b4
    // write them out anew before anything is asked, and sends nothing unless said so.
    said_outside(repo.path(), &["checkout", "-q", "b4/probe"]);
    let mut session = asked_in(
        repo.path(),
        &["send", "--reflect", "--no-sign", "b4/probe"],
        &surroundings,
    );
    assert!(asks_whether_to_send(&session), "{}", screen(&session));
    session.press(b"n\n");
    let ended = session.end("nothing was sent");
    assert_eq!(ended.code, 1, "{}", ended.shown);
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");
    assert!(nothing_left(&scratch));
}

#[test]
fn what_b4_wrote_with_the_work_tree_switched_meanwhile_is_no_preview_in_the_workbench_either() {
    if !repository::has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repository::repo(&letter(&["To: Series List <series@example.org>"]), true);
    repository::checkout(repo.path(), "b4/probe");
    another_series(repo.path());
    let (_room, asked, hold, release, held) = held_b4();
    let path = format!(
        "{}:{}",
        held.path().display(),
        std::env::var("PATH").expect("a path")
    );
    // The series of b4/probe, which is not the one committed to last.
    let (scratch, mut session) = unsent_in(&repo, &["b4/probe"], &[("PATH", &path)], None);

    // The work tree is switched to the other series before the tab is opened, as in another
    // terminal: b4 would write that one out, so it is asked to write nothing.
    said_outside(repo.path(), &["checkout", "-q", "b4/another"]);
    session.press(b"p");
    session.press(b"\t");
    session.press(b"\t");
    assert!(
        session.shows_all(&[
            "b4 wrote nothing:",
            "the work tree has `b4/another` checked out, and not `b4/probe`",
            SETTLED_ON_THE_PANEL,
        ]),
        "the panel says why b4 wrote nothing:\n{}",
        screen(&session)
    );
    assert!(!asked.exists(), "b4 was asked to write nothing out");
    session.press(b"q");
    said_outside(repo.path(), &["checkout", "-q", "b4/probe"]);

    // Back on the branch, the tab of what would go out has b4 write the messages out: b4 is
    // held before it does.
    std::fs::write(&hold, b"").expect("b4 is held from now on");
    session.press(b"p");
    session.press(b"\t");
    session.press(b"\t");
    assert!(
        session.shows_all(&["b4 is writing the messages out"]),
        "b4 is writing:\n{}",
        screen(&session)
    );
    until_b4_is_asked_to_write(&asked);

    // Meanwhile the work tree is switched to the other series, as from another terminal, and
    // b4 is let go: what it wrote is of that one, no preview of this.
    said_outside(repo.path(), &["checkout", "-q", "b4/another"]);
    std::fs::write(&release, b"").expect("b4 is let go");
    assert!(
        session.shows_all(&[
            "b4 wrote nothing:",
            "the work tree has `b4/another` checked out, and not `b4/probe`",
            SETTLED_ON_THE_PANEL,
        ]),
        "the panel says why b4 wrote nothing:\n{}",
        screen(&session)
    );

    // Switched back, what was refused is no preview to send from: s asks nothing of anyone.
    said_outside(repo.path(), &["checkout", "-q", "b4/probe"]);
    session.press(b"s");
    assert!(
        session.shows_all(&["nothing is sent unseen: r asks b4 again."]),
        "nothing is asked:\n{}",
        screen(&session)
    );
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");

    // S has b4 write them out without a signature, for the series as it stands: that is
    // what is looked over before anything is asked.
    session.press(b"S");
    assert!(
        session.comes_to(
            &["1 message as they would go out"],
            &["nothing is sent unseen"]
        ),
        "b4 wrote them out anew:\n{}",
        screen(&session)
    );
    session.press(b"s");
    assert!(
        session.shows_all(&["what would go out for b4/probe, and to whom:"]),
        "the box asks whether, and to whom:\n{}",
        screen(&session)
    );
    session.looked_over();
    session.press(b"n");
    assert!(
        session.comes_to(&["1 message as they would go out"], &["and to whom:"]),
        "n sends nothing, and the box is gone:\n{}",
        screen(&session)
    );
    assert!(versions_sent(repo.path()).is_empty(), "no version was sent");
    assert!(
        nothing_left(&scratch),
        "what was written out goes with the workbench"
    );

    session.press(b"q");
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0, "{}", ended.shown);
    assert!(ended.terminal_is_as_it_was);
}
