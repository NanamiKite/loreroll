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

use std::io::{Read, Write};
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

#[test]
fn ticking_one_segment_of_a_multi_comment_mail_in_the_pty_leaves_siblings_unticked_and_matches_status_json()
 {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::multi_comment_thread(
            "Handle EPROBE_DEFER here.",
            "Log the error before returning.",
        )),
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
        session.shows("EPROBE_DEFER"),
        "both inline comments appear on screen:\n{}",
        screen(&session)
    );
    // Step to the second comment (segment 1) in the same mail and tick only that segment.
    session.press(b"n");
    session.press(b"n");
    session.press(b"x");
    assert!(
        session.shows_all(&["[ ]", "[x]", "1 ticked"]),
        "one sibling stays [ ] while the ticked segment shows [x] and 1 ticked:\n{}",
        screen(&session)
    );
    session.press(b"q");
    let ended = session.end(LEAVES_THE_SCREEN);
    assert_eq!(ended.code, 0);
    assert!(ended.terminal_is_as_it_was);

    // `status --json` matches the PTY state: 2 items sharing msgid r1@example.org, only segment 1 ticked.
    let status = Command::new(EXE)
        .current_dir(repo.path())
        .env_clear()
        .env("PATH", std::env::var("PATH").expect("a path"))
        .envs(surroundings)
        .args(["status", "--json"])
        .output()
        .expect("the status is told");
    assert!(status.status.success(), "{:?}", status.stderr);
    let status: serde_json::Value =
        serde_json::from_slice(&status.stdout).expect("stdout is one JSON document");
    let review = &status["series"][0]["review"];
    assert_eq!(review["comments"].as_u64(), Some(2), "{status}");
    assert_eq!(review["ticked"].as_u64(), Some(1), "{status}");
    let items = review["items"].as_array().expect("review items array");
    assert_eq!(items.len(), 2, "{status}");
    assert_eq!(items[0]["msgid"].as_str(), Some("r1@example.org"));
    assert_eq!(items[1]["msgid"].as_str(), Some("r1@example.org"));
    assert_eq!(items[0]["segment"].as_u64(), Some(0));
    assert_eq!(items[1]["segment"].as_u64(), Some(1));
    assert_eq!(items[0]["ticked"].as_bool(), Some(false));
    assert_eq!(items[1]["ticked"].as_bool(), Some(true));
    assert_ne!(items[0]["comment_key"], items[1]["comment_key"]);
}

#[test]
fn a_key_said_right_after_the_window_changed_is_answered_every_time() {
    let (_dir, mut session) = started();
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
        if round % 2 == 0 {
            session.press(b"?");
            assert!(
                session.shows_all(&[" commands · the thread "]),
                "round {round}, on a window {cols} wide: the key said right after the window changed is answered:\n{}",
                screen(&session)
            );
        } else {
            session.press(b"q");
            assert!(
                session.comes_to(&["? commands"], &["Enter do"]),
                "round {round}, on a window {cols} wide: the key said right after the window changed is answered:\n{}",
                screen(&session)
            );
        }
    }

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
