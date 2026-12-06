//! The interface on a terminal of its own, and the terminal as it is left.
#![cfg(unix)]

#[path = "support/mbox.rs"]
mod mbox;

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_loreroll");
/// What a terminal is told when a program enters its alternate screen, and when it leaves.
const ENTERS_THE_SCREEN: &str = "\x1b[?1049h";
const LEAVES_THE_SCREEN: &str = "\x1b[?1049l";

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
}

#[allow(clippy::expect_used)]
impl Session {
    fn start(file: &Path) -> Self {
        let pair = portable_pty::native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("a terminal");
        let before = format!("{:?}", pair.master.get_termios());
        let mut command = CommandBuilder::new(EXE);
        command.arg("open");
        command.arg("--file");
        command.arg(file);
        command.env("TERM", "xterm-256color");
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

    fn press(&mut self, key: &[u8]) {
        self.keys.write_all(key).expect("the key is sent");
        self.keys.flush().expect("the key goes out");
    }

    /// Waits for the interface to end.
    fn end(mut self) -> Ended {
        let code = self.child.wait().expect("the interface ends").exit_code();
        thread::sleep(Duration::from_millis(50));
        let shown = self
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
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
        session.shows("bottom"),
        "the help lists the keys on the screen"
    );
    session.press(b"j");
    session.press(b"q");
    let ended = session.end();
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
    let ended = session.end();
    assert_eq!(ended.code, 0);
    assert!(ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN));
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
        let ended = session.end();
        assert_eq!(ended.code, code, "SIG{signal}");
        assert!(ended.shown.trim_end().ends_with(LEAVES_THE_SCREEN));
        assert!(ended.terminal_is_as_it_was, "SIG{signal} leaves raw mode");
    }
}
