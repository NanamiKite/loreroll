//! The program as it runs without a terminal.

#[path = "support/archive.rs"]
mod archive;
#[path = "support/mbox.rs"]
mod mbox;

use std::io::Write;
use std::process::{Command, Output, Stdio};

use archive::{Answer, Archive, PATCH, gzipped};
use tempfile::TempDir;

const EXE: &str = env!("CARGO_BIN_EXE_loreroll");
const USER_AGENT: &str = concat!(
    "loreroll/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/NanamiKite/loreroll)"
);

#[allow(clippy::expect_used)]
fn run(args: &[&str], stdin: &[u8]) -> Output {
    run_with(args, stdin, &[])
}

#[allow(clippy::expect_used)]
fn run_with(args: &[&str], stdin: &[u8], env: &[(&str, &str)]) -> Output {
    // A run with no directories of its own keeps its copies and its state under one of the
    // test's. Without a home in the environment the user's own is found all the same.
    let scratch = tempfile::tempdir().expect("a directory for the run");
    let mut child = Command::new(EXE)
        .args(args)
        .env_clear()
        .env("XDG_CACHE_HOME", scratch.path())
        .env("XDG_STATE_HOME", scratch.path())
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin)
        .expect("stdin takes the thread");
    child.wait_with_output().expect("the program ends")
}

#[allow(clippy::expect_used)]
fn run_ok(args: &[&str], stdin: &[u8]) -> Output {
    let output = run(args, stdin);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[allow(clippy::expect_used)]
fn json(output: &Output) -> serde_json::Value {
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    serde_json::from_str(&text(&output.stdout)).expect("stdout is one JSON document")
}

#[allow(clippy::expect_used)]
fn file(name: &str, bytes: &[u8]) -> TempDir {
    let dir = tempfile::tempdir().expect("a directory");
    std::fs::write(dir.path().join(name), bytes).expect("the file is written");
    dir
}

#[test]
fn help_and_version_are_printed() {
    let help = run_ok(&["--help"], &[]);
    assert!(
        text(&help.stdout).starts_with("loreroll: review replies placed"),
        "{}",
        text(&help.stdout)
    );
    assert!(text(&help.stdout).contains("loreroll open [--json]"));
    assert_eq!(
        run_ok(&["--version"], &[]).stdout,
        format!("loreroll {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
}

#[test]
fn a_file_is_printed_as_json() {
    let dir = file("thread.mbox", &mbox::thread("Needs a comment."));
    let path = dir.path().join("thread.mbox");
    let path = path.to_str().expect("the path is text");
    let opened = json(&run_ok(&["open", "--json", "--file", path], &[]));
    assert_eq!(opened["schema_version"], 1);
    assert_eq!(opened["engine_revision"], 2);
    assert_eq!(opened["loaded"], serde_json::json!({ "error": null }));
    assert_eq!(
        opened["thread"]["origin"],
        serde_json::json!({ "file": { "path": path } })
    );
    assert_eq!(
        opened["thread"]["series"][0]["patches"][0]["subject"],
        "frobnicator: check the return value"
    );
    let comment = &opened["thread"]["comments"][0];
    assert_eq!(comment["text"], "Needs a comment.");
    assert_eq!(comment["anchor"]["confidence"], "high");
    assert_eq!(comment["anchor"]["target"]["line"]["path"], "a.c");
}

#[test]
fn stdin_is_read_as_a_thread() {
    let opened = json(&run_ok(
        &["open", "--json", "-"],
        &mbox::thread("Needs a comment."),
    ));
    assert_eq!(opened["thread"]["origin"], "stdin");
    assert_eq!(opened["thread"]["comments"][0]["text"], "Needs a comment.");
}

#[test]
fn a_gzipped_file_is_read_like_a_plain_one() {
    let dir = file(
        "thread.mbox.gz",
        &gzipped(&mbox::thread("Needs a comment.")),
    );
    let path = dir.path().join("thread.mbox.gz");
    let opened = json(&run_ok(
        &["open", "--json", "--file", path.to_str().expect("text")],
        &[],
    ));
    assert_eq!(opened["thread"]["comments"][0]["text"], "Needs a comment.");
}

#[test]
fn without_a_terminal_the_thread_is_printed_as_text() {
    let dir = file("thread.mbox", &mbox::thread("Needs a comment."));
    let output = run_ok(
        &[
            "open",
            "--file",
            dir.path().join("thread.mbox").to_str().expect("text"),
        ],
        &[],
    );
    let text = text(&output.stdout);
    assert!(
        text.contains("── [PATCH] frobnicator: check the return value"),
        "{text}"
    );
    assert!(text.contains("+         return ret;"), "{text}");
    assert!(
        text.contains("╭ Rev · 1970-01-01 · high (unique quote)\n  │ Needs a comment."),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "no terminal, no escape codes");
}

#[test]
fn a_thread_that_cannot_be_read_is_one_json_error_or_one_sentence() {
    let missing = "/nowhere/at/all/thread.mbox";
    let as_json = run(&["open", "--json", "--file", missing], &[]);
    assert_eq!(as_json.status.code(), Some(1));
    let error = json(&as_json);
    assert_eq!(error["kind"], "io");
    assert!(
        error["message"]
            .as_str()
            .expect("a message")
            .contains(missing)
    );

    let as_text = run(&["open", "--file", missing], &[]);
    assert_eq!(as_text.status.code(), Some(1));
    assert!(as_text.stdout.is_empty());
    assert!(
        text(&as_text.stderr).starts_with(&format!("loreroll: reading {missing}: ")),
        "{}",
        text(&as_text.stderr)
    );
}

#[test]
fn what_makes_no_sense_on_the_command_line_is_explained() {
    let output = run(&["open", "--nope"], &[]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("loreroll: unknown option `--nope`"),
        "{stderr}"
    );
    assert!(stderr.contains("Usage:"), "the help follows the sentence");
}

#[test]
fn the_archive_is_asked_politely_and_then_left_alone() {
    let cache = tempfile::tempdir().expect("a cache directory");
    let cache = cache.path().to_str().expect("text");
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let address = format!("{}/all/{PATCH}/T/#u", archive.base_url);
    let open = |flags: &[&str]| -> serde_json::Value {
        let mut args = vec!["open", "--json", "--cache-dir", cache, &address];
        args.extend(flags);
        json(&run_with(&args, &[], &[("XDG_STATE_HOME", cache)]))
    };

    let first = open(&[]);
    assert_eq!(first["thread"]["comments"][0]["text"], "Needs a comment.");
    let asked = archive.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].line,
        format!("GET /all/{PATCH}/t.mbox.gz HTTP/1.1")
    );
    assert_eq!(asked[0].header("user-agent"), Some(USER_AGENT));
    assert_eq!(
        asked[0].header("if-none-match"),
        None,
        "nothing is known about the thread yet"
    );

    let again = open(&[]);
    assert_eq!(again["thread"], first["thread"]);
    assert_eq!(
        archive.asked().len(),
        1,
        "a copy less than a quarter of an hour old is not asked about"
    );

    let refreshed = open(&["--refresh"]);
    assert_eq!(refreshed["loaded"]["error"], serde_json::json!(null));
    let asked = archive.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(
        asked[1].header("if-none-match"),
        Some("\"v1\""),
        "the refresh says what the cache holds"
    );
}

#[test]
fn a_pause_the_archive_asks_for_is_reported_with_its_length() {
    let archive = Archive::start(Answer::Pause {
        status: 503,
        retry_after: 120,
    });
    let address = format!("{}/all/{PATCH}", archive.base_url);
    let as_json = run(&["open", "--json", &address], &[]);
    assert_eq!(as_json.status.code(), Some(1));
    let error = json(&as_json);
    assert_eq!(error["kind"], "backoff");
    assert_eq!(error["status"], 503);
    assert_eq!(error["retry_after"], 120);
    assert_eq!(archive.asked().len(), 1, "one request, no retry");

    let as_text = run(&["open", &address], &[]);
    assert_eq!(as_text.status.code(), Some(1));
    assert!(
        text(&as_text.stderr)
            .contains("the archive asked for a pause (HTTP 503), retry after 120 s"),
        "{}",
        text(&as_text.stderr)
    );
}

#[test]
fn a_cache_directory_that_was_just_made_keeps_the_thread() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = dir.path().to_str().expect("the path is text");
    let address = format!("{}/all/{PATCH}", archive.base_url);
    let args = ["open", "--json", "--cache-dir", cache, &address];
    // The system's temporary directory is out of reach. A thread is kept by being written
    // where it ends up, not by being written elsewhere and moved there: a move between two
    // filesystems is a copy, and fails where the two are far apart.
    let nowhere = [("TMPDIR", "/nowhere"), ("XDG_STATE_HOME", cache)];
    let first = run_with(&args, &[], &nowhere);
    let second = run_with(&args, &[], &nowhere);

    assert_eq!(
        json(&first)["thread"]["comments"][0]["text"],
        "Needs a comment."
    );
    assert_eq!(
        json(&second)["thread"]["comments"][0]["text"],
        "Needs a comment."
    );
    assert_eq!(
        archive.asked().len(),
        1,
        "the second run is served from the cache"
    );
}

#[test]
fn an_archive_that_cannot_be_reached_is_a_fetch_error_asked_once() {
    let archive = Archive::start(Answer::Closed);
    let address = format!("{}/all/{PATCH}", archive.base_url);
    let output = run(&["open", "--json", &address], &[]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(json(&output)["kind"], "fetch");
    assert_eq!(archive.asked().len(), 1, "nothing is retried");
}

#[test]
fn a_refresh_brings_in_what_the_archive_has_now() {
    let cache = tempfile::tempdir().expect("a cache directory");
    let cache = cache.path().to_str().expect("text");
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("First words.")),
        etag: "\"v1\"",
    });
    let address = format!("{}/all/{PATCH}", archive.base_url);
    let said = |flags: &[&str]| -> String {
        let mut args = vec!["open", "--json", "--cache-dir", cache, &address];
        args.extend(flags);
        json(&run_with(&args, &[], &[("XDG_STATE_HOME", cache)]))["thread"]["comments"][0]["text"]
            .as_str()
            .expect("the reply is a comment")
            .to_string()
    };
    assert_eq!(said(&[]), "First words.");

    archive.answer(Answer::Thread {
        body: gzipped(&mbox::thread("Changed since.")),
        etag: "\"v2\"",
    });
    assert_eq!(
        said(&[]),
        "First words.",
        "the copy is not a quarter of an hour old"
    );
    assert_eq!(archive.asked().len(), 1);
    assert_eq!(said(&["--refresh"]), "Changed since.");
    assert_eq!(archive.asked().len(), 2);
}

#[test]
fn without_a_cache_dir_the_users_cache_directory_is_used() {
    let home = tempfile::tempdir().expect("a place for the cache");
    let home = home.path().to_str().expect("text");
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let address = format!("{}/all/{PATCH}", archive.base_url);
    let open = || {
        run_with(
            &["open", "--json", &address],
            &[],
            &[("XDG_CACHE_HOME", home), ("XDG_STATE_HOME", home)],
        )
    };
    let first = open();
    assert!(first.status.success(), "{}", text(&first.stderr));
    assert!(
        std::path::Path::new(home).join("loreroll").is_dir(),
        "the copy lives under `loreroll/` in the user's cache directory"
    );
    let again = open();
    assert!(again.status.success(), "{}", text(&again.stderr));
    assert_eq!(json(&again)["thread"], json(&first)["thread"]);
    assert_eq!(
        archive.asked().len(),
        1,
        "the second run is served from the user's cache"
    );
}

#[test]
fn without_a_state_dir_the_users_state_directory_is_used() {
    let home = tempfile::tempdir().expect("a place for the state");
    let home = home.path().to_str().expect("text");
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let address = format!("{}/all/{}", archive.base_url, PATCH);
    let output = run_with(
        &["open", "--json", &address],
        &[],
        &[("XDG_STATE_HOME", home)],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        std::path::Path::new(home)
            .join("loreroll")
            .join("loreroll.db")
            .is_file(),
        "the index of the cache lives under `loreroll/` in the user's state directory"
    );
}
