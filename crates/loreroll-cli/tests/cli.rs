//! The program as it runs without a terminal.

#[path = "support/archive.rs"]
mod archive;
#[path = "support/mbox.rs"]
mod mbox;
#[path = "support/repository.rs"]
#[allow(dead_code)]
mod repository;

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use archive::{Answer, Archive, PATCH, gzipped};
use repository::{COVER_SENT, COVER_UNSENT, checkout, has, kept_away, repo, said_of};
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
    run_from(
        &std::env::current_dir().expect("a directory to run in"),
        args,
        stdin,
        env,
    )
}

/// The same, with `dir` as the directory the program is started in.
#[allow(clippy::expect_used)]
fn run_from(dir: &Path, args: &[&str], stdin: &[u8], env: &[(&str, &str)]) -> Output {
    // A run with no directories of its own keeps its copies and its state under one of the
    // test's. Without a home in the environment the user's own is found all the same.
    let scratch = tempfile::tempdir().expect("a directory for the run");
    let mut child = Command::new(EXE)
        .current_dir(dir)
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
    assert_eq!(opened["schema_version"], loreroll_core::SCHEMA_VERSION);
    assert_eq!(opened["engine_revision"], loreroll_core::ENGINE_REVISION);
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

#[allow(clippy::expect_used)]
fn within(env: &[(String, String)]) -> Vec<(&str, &str)> {
    env.iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

#[test]
fn the_status_tells_of_each_series_and_of_the_review_of_what_it_sent() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    let home = tempfile::tempdir().expect("a home");
    let mut env = kept_away(home.path());
    env.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    let status = json(&run_from(
        repo.path(),
        &["status", "--json"],
        &[],
        &within(&env),
    ));

    assert_eq!(
        (
            status["schema_version"].as_u64(),
            status["root"].as_str(),
            status["current"].as_str(),
        ),
        (
            Some(u64::from(loreroll_core::SCHEMA_VERSION)),
            Some(repo.path().to_str().expect("a path of text")),
            Some("main"),
        )
    );
    assert_eq!(status["unreadable"], serde_json::json!([]));
    let series = status["series"].as_array().expect("the series");
    assert_eq!(series.len(), 1);
    let probe = &series[0];
    assert_eq!(
        (
            probe["branch"].as_str(),
            probe["change_id"].as_str(),
            probe["title"].as_str(),
            probe["revision"].as_u64(),
        ),
        (
            Some("b4/probe"),
            Some("20261207-frobnicator-dfecd3601f64"),
            Some("frobnicator: check the return value"),
            Some(2),
        )
    );
    assert_eq!(
        (
            probe["patches"].as_array().expect("the patches").len(),
            probe["patches"][0]["subject"].as_str(),
            probe["patches"][0]["files"][0].as_str(),
        ),
        (1, Some("frobnicator: check the return value"), Some("a.c"))
    );
    assert_eq!(probe["sent"].as_u64(), Some(1));
    assert!(probe["unreviewed"].is_null(), "{probe}");
    let review = &probe["review"];
    assert_eq!(
        (
            review["version"].as_u64(),
            review["msgid"].as_str(),
            review["comments"].as_u64(),
            review["ticked"].as_u64(),
            review["outdated"].as_u64(),
        ),
        (Some(1), Some(PATCH), Some(1), Some(0), Some(0))
    );
    let items = review["items"].as_array().expect("review items");
    assert_eq!(items.len(), 1, "{probe}");
    assert_eq!(items[0]["msgid"].as_str(), Some("r1@example.org"));
    assert_eq!(items[0]["segment"].as_u64(), Some(0));
    assert_eq!(items[0]["ticked"].as_bool(), Some(false));
    assert!(
        items[0]["comment_key"]
            .as_str()
            .is_some_and(|k| k.starts_with("r1@example.org#"))
    );
    assert!(items[0]["place"].is_object(), "{probe}");
    assert!(items[0]["outdated"].is_null(), "{probe}");
    // b4 was asked, and either what it said or why it said nothing is told of.
    assert_ne!(
        probe["b4"].is_object(),
        probe["refused"].is_string(),
        "{probe}"
    );
    // The thread was asked of the archive the environment names, once.
    let asked = archive.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].line.contains("/all/p1@example.org/t.mbox.gz"),
        "{}",
        asked[0].line
    );
}

#[test]
fn a_series_that_sent_nothing_is_said_so_as_text() {
    let repo = repo(COVER_UNSENT, false);
    let home = tempfile::tempdir().expect("a home");
    let output = run_from(
        repo.path(),
        &["status"],
        &[],
        &within(&kept_away(home.path())),
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    let text = text(&output.stdout);
    assert!(
        text.starts_with(&format!(
            "{} on main\nb4/probe v1 0 patches\n",
            repo.path().display()
        )),
        "{text}"
    );
    assert!(text.ends_with("  not sent yet\n"), "{text}");
}

#[test]
fn the_status_outside_a_repository_is_one_sentence() {
    let nowhere = tempfile::tempdir().expect("a directory that is no repository");
    let home = tempfile::tempdir().expect("a home");
    let output = run_from(
        nowhere.path(),
        &["status"],
        &[],
        &within(&kept_away(home.path())),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert!(
        text(&output.stderr).starts_with("loreroll: "),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn with_no_command_the_series_are_told_of_as_status_does() {
    let repo = repo(COVER_UNSENT, false);
    let home = tempfile::tempdir().expect("a home");
    let kept = kept_away(home.path());
    let env = within(&kept);
    let bare = run_from(repo.path(), &[], &[], &env);
    assert!(bare.status.success(), "{}", text(&bare.stderr));
    assert!(
        text(&bare.stdout).contains("b4/probe v1 0 patches"),
        "{}",
        text(&bare.stdout)
    );
    assert_eq!(
        text(&bare.stdout),
        text(&run_from(repo.path(), &["status"], &[], &env).stdout)
    );
}

#[test]
fn a_branch_names_the_series_to_open_on_and_the_workbench_has_no_json() {
    let repo = repo(COVER_UNSENT, false);
    let home = tempfile::tempdir().expect("a home");
    let kept = kept_away(home.path());
    let env = within(&kept);
    let named = run_from(repo.path(), &["b4/probe", "--refresh"], &[], &env);
    assert!(named.status.success(), "{}", text(&named.stderr));
    assert_eq!(
        text(&named.stdout),
        text(&run_from(repo.path(), &["status"], &[], &env).stdout)
    );

    let refused = run_from(repo.path(), &["--json"], &[], &env);
    assert_eq!(refused.status.code(), Some(2));
    let stderr = text(&refused.stderr);
    assert!(
        stderr.starts_with("loreroll: the workbench draws on a terminal"),
        "{stderr}"
    );
    assert!(stderr.contains("Usage:"), "the help follows the sentence");
    assert_eq!(
        run_from(repo.path(), &["a", "b"], &[], &env).status.code(),
        Some(2)
    );
}

#[test]
fn the_trailers_are_listed_and_added_only_when_asked() {
    if !has(&["b4", "--version"]) || !has(&["git", "filter-repo", "--version"]) {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread(
            "Needs a comment.\n\nReviewed-by: Rev <rev@example.org>",
        )),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    checkout(repo.path(), "b4/probe");
    let home = tempfile::tempdir().expect("a home");
    let mut kept = kept_away(home.path());
    kept.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    let env = within(&kept);
    const REVIEWED: &str = "Reviewed-by: Rev <rev@example.org>";

    // Said which it would add, and added nothing.
    let listed = run_from(repo.path(), &["trailers"], &[], &env);
    assert!(listed.status.success(), "{}", text(&listed.stderr));
    let said = text(&listed.stdout);
    assert!(
        said.starts_with("b4/probe, review of v1: b4 would add:\n\n"),
        "{said}"
    );
    assert!(said.contains(&format!("+ {REVIEWED}")), "{said}");
    assert!(
        said.trim_end().ends_with(
            "To add them to the patches, run `loreroll trailers --apply b4/probe`: b4 rewrites the commits of the branch."
        ),
        "{said}"
    );
    assert!(
        !said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "the patch is as it was"
    );

    let document = json(&run_from(repo.path(), &["trailers", "--json"], &[], &env));
    assert_eq!(
        (
            document["schema_version"].as_u64(),
            document["branch"].as_str(),
            document["version"].as_u64(),
            document["msgid"].as_str(),
            document["result"].as_str(),
        ),
        (
            Some(u64::from(loreroll_core::SCHEMA_VERSION)),
            Some("b4/probe"),
            Some(1),
            Some(PATCH),
            Some("would_add")
        )
    );
    assert!(
        document["b4"]
            .as_str()
            .is_some_and(|said| said.contains(&format!("+ {REVIEWED}"))),
        "{document}"
    );

    // Added when asked to.
    let added = run_from(repo.path(), &["trailers", "--apply"], &[], &env);
    assert!(added.status.success(), "{}", text(&added.stderr));
    assert!(
        text(&added.stdout).contains("Trailers updated."),
        "{}",
        text(&added.stdout)
    );
    assert!(
        said_of(repo.path(), "b4/probe").contains(REVIEWED),
        "the patch says who reviewed it"
    );
    // Each run keeps a cache of its own, and asked the archive for the thread once.
    assert_eq!(archive.asked().len(), 3, "{:?}", archive.asked());
}

#[test]
fn trailers_need_a_series_that_sent_and_is_checked_out_somewhere() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let home = tempfile::tempdir().expect("a home");
    let mut kept = kept_away(home.path());
    kept.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    let env = within(&kept);

    // b4 works on the branch where it is checked out, and `main` is.
    let sent = repo(COVER_SENT, true);
    let refused = run_from(sent.path(), &["trailers"], &[], &env);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty(), "{}", text(&refused.stdout));
    assert!(
        text(&refused.stderr).contains("is checked out in no work tree"),
        "{}",
        text(&refused.stderr)
    );

    // Nothing was sent: there is no review to collect trailers from.
    let unsent = repo(COVER_UNSENT, false);
    for args in [&["trailers"][..], &["trailers", "--json"][..]] {
        let refused = run_from(unsent.path(), args, &[], &env);
        assert_eq!(refused.status.code(), Some(1));
        assert_eq!(
            text(&refused.stderr),
            "loreroll: b4/probe has not been sent yet: there is no review to collect trailers from\n"
        );
    }

    let elsewhere = run_from(unsent.path(), &["trailers", "b4/elsewhere"], &[], &env);
    assert_eq!(elsewhere.status.code(), Some(1));
    assert_eq!(
        text(&elsewhere.stderr),
        "loreroll: no series b4 prep manages is on a branch named `b4/elsewhere`\n"
    );
}

/// `git` with these arguments in the repository at `dir`, with none of the person's own
/// configuration.
#[allow(clippy::expect_used)]
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {} was refused: {}",
        args.join(" "),
        text(&output.stderr)
    );
}

/// A home of the run's own and a state directory over a state file that is no state file,
/// both kept by the caller for as long as the run lasts, and the environment that names them
/// with the archive on this machine.
#[allow(clippy::expect_used)]
fn with_broken_state(archive: &Archive) -> (TempDir, TempDir, Vec<(String, String)>) {
    let home = tempfile::tempdir().expect("a home");
    let broken = tempfile::tempdir().expect("a state directory");
    std::fs::create_dir_all(broken.path().join("loreroll")).expect("the directory is made");
    std::fs::write(
        broken.path().join("loreroll").join("loreroll.db"),
        b"not a state file",
    )
    .expect("the file is written");
    let mut env = kept_away(home.path());
    env.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    env.push((
        String::from("XDG_STATE_HOME"),
        broken.path().display().to_string(),
    ));
    (home, broken, env)
}

#[test]
fn a_state_file_that_cannot_be_opened_is_heard_of_and_the_archive_is_left_alone() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    checkout(repo.path(), "b4/probe");
    let (home, _broken, env) = with_broken_state(&archive);
    let env = within(&env);

    // One sentence on stderr, nothing on stdout.
    for args in [
        &["open", PATCH][..],
        &["status"][..],
        &["trailers", "b4/probe"][..],
    ] {
        let output = run_from(repo.path(), args, &[], &env);
        let said = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {said}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(
            said.starts_with("loreroll: ") && said.contains("loreroll.db"),
            "{args:?}: {said}"
        );
        assert!(!said.trim_end().contains('\n'), "one sentence: {said}");
    }
    // As JSON the document of one line says the state file is why.
    let output = run_from(repo.path(), &["open", "--json", PATCH], &[], &env);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let refused: serde_json::Value =
        serde_json::from_str(&text(&output.stdout)).expect("stdout is one line of JSON");
    assert_eq!(refused["kind"], "state");
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|message| message.contains("loreroll.db")),
        "{refused}"
    );
    // Without the state file no pause could be kept: the archive is not asked at all.
    assert!(archive.asked().is_empty(), "{:?}", archive.asked());

    // A thread read from a file needs no state file.
    let dir = file("thread.mbox", &mbox::thread("Needs a comment."));
    let path = dir.path().join("thread.mbox");
    let path = path.to_str().expect("the path is text");
    let opened = json(&run_from(
        home.path(),
        &["open", "--json", "--file", path],
        &[],
        &env,
    ));
    assert_eq!(opened["thread"]["comments"][0]["text"], "Needs a comment.");

    // Nor do the help and the version.
    for args in [&["--help"][..], &["--version"][..]] {
        let output = run_from(home.path(), args, &[], &env);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            text(&output.stderr)
        );
        assert!(output.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn what_is_printed_carries_no_terminal_commands() {
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    // The title of a patch is written by whoever made the patch.
    checkout(repo.path(), "b4/probe");
    git(
        repo.path(),
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            "frobnicator: check the \u{1b}]0;owned\u{7} value",
        ],
    );
    checkout(repo.path(), "main");
    let home = tempfile::tempdir().expect("a home");
    let mut kept = kept_away(home.path());
    kept.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    let env = within(&kept);

    let output = run_from(repo.path(), &["status"], &[], &env);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.contains("frobnicator: check the \\u{1b}]0;owned\\u{7} value"),
        "{printed:?}"
    );
    assert!(!output.stdout.contains(&0x1b), "{printed:?}");
    // JSON writes such a character as text of its own.
    let status = json(&run_from(repo.path(), &["status", "--json"], &[], &env));
    assert!(
        status["series"][0]["patches"][0]["subject"]
            .as_str()
            .is_some_and(|subject| subject.contains('\u{1b}')),
        "{status}"
    );
}

#[test]
fn what_b4_says_of_the_trailers_is_printed_with_no_terminal_commands_in_it() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    const OWNED: &str = "Reviewed-by: R\u{1b}]0;owned\u{7}v <rev@example.org>";
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread(&format!("Needs a comment.\n\n{OWNED}"))),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    checkout(repo.path(), "b4/probe");
    let home = tempfile::tempdir().expect("a home");
    let mut kept = kept_away(home.path());
    kept.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    // The mailbox b4 reads is written under TMPDIR: a directory of the test's own.
    let scratch = tempfile::tempdir().expect("a directory for what is written out");
    kept.push((String::from("TMPDIR"), scratch.path().display().to_string()));
    let env = within(&kept);

    let output = run_from(repo.path(), &["trailers", "b4/probe"], &[], &env);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.contains("+ Reviewed-by: R\\u{1b}]0;owned\\u{7}v <rev@example.org>"),
        "{printed:?}"
    );
    assert!(!output.stdout.contains(&0x1b), "{printed:?}");
    let told = json(&run_from(
        repo.path(),
        &["trailers", "--json", "b4/probe"],
        &[],
        &env,
    ));
    assert!(
        told["b4"]
            .as_str()
            .is_some_and(|said| said.contains('\u{1b}')),
        "{told}"
    );
    // The mailbox went with the command.
    assert!(
        scratch
            .path()
            .read_dir()
            .expect("the directory")
            .next()
            .is_none(),
        "nothing is left under TMPDIR"
    );
}

#[test]
fn a_series_whose_start_only_b4_can_say_and_which_said_nothing_has_patches_not_known() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask");
        return;
    }
    let archive = Archive::start(Answer::Thread {
        body: gzipped(&mbox::thread("Needs a comment.")),
        etag: "\"v1\"",
    });
    let repo = repo(COVER_SENT, true);
    // b4 keeps the letter as the last commit of the series, so where the series starts is
    // for b4 to say. The work tree has changes not committed: b4 says nothing.
    git(
        repo.path(),
        &[
            "config",
            "branch.b4/probe.b4-prep-cover-strategy",
            "tip-commit",
        ],
    );
    std::fs::write(repo.path().join("a.c"), "a\nbeing edited\n").expect("the file is written");
    let home = tempfile::tempdir().expect("a home");
    let mut kept = kept_away(home.path());
    kept.push((String::from("LORE_BASE_URL"), archive.base_url.clone()));
    let env = within(&kept);

    let output = run_from(repo.path(), &["status"], &[], &env);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let refused = "`b4` works on a branch only in a work tree without uncommitted changes";
    assert!(
        text(&output.stdout).contains(&format!(
            "b4/probe v2 patches not known\n  b4 said nothing: {refused}\n  the review of v1 \
             could not be read: b4/probe: its patches are not known, b4 saying nothing of it: \
             {refused}\n"
        )),
        "{}",
        text(&output.stdout)
    );
    let status = json(&run_from(repo.path(), &["status", "--json"], &[], &env));
    let probe = &status["series"][0];
    assert_eq!(
        (
            probe["patches_known"].as_bool(),
            probe["patches"].as_array().map(Vec::len),
            probe["b4"].is_null(),
        ),
        (Some(false), Some(0), true),
        "{probe}"
    );
    assert!(
        probe["unreviewed"]
            .as_str()
            .is_some_and(|why| why.contains("its patches are not known")),
        "{probe}"
    );
    // Nothing was placed, so the review was not asked for.
    assert!(archive.asked().is_empty(), "{:?}", archive.asked());
}

#[test]
fn what_the_mail_holds_is_one_json_document_and_carries_no_terminal_commands() {
    // JSON writes a control character of the C0 range as text, but DEL and the C1 range as
    // they are: a terminal takes those for commands of its own.
    const SAID: &str = "a\u{1b}b\u{7f}c\u{9b}d\u{85}e";
    let dir = file("thread.mbox", &mbox::thread(SAID));
    let path = dir.path().join("thread.mbox");
    let path = path.to_str().expect("the path is text");

    let opened = run_ok(&["open", "--json", "--file", path], &[]);
    assert_eq!(json(&opened)["thread"]["comments"][0]["text"], SAID);
    assert!(
        !text(&opened.stdout)
            .chars()
            .any(|c| c.is_control() && c != '\n'),
        "{}",
        text(&opened.stdout)
    );

    // As text, the same mail is written out.
    let printed = text(&run_ok(&["open", "--file", path], &[]).stdout);
    assert!(
        printed.contains("a\\u{1b}b\\u{7f}c\\u{9b}d\\u{85}e"),
        "{printed:?}"
    );
}

/// Makes `script` a program that can be run.
#[allow(clippy::expect_used)]
fn executable(script: &Path) {
    let mut right = std::fs::metadata(script)
        .expect("the script is there")
        .permissions();
    right.set_mode(0o755);
    std::fs::set_permissions(script, right).expect("the script can be run");
}

/// The tags of the repository at `dir`: what b4 makes when a version is sent.
#[allow(clippy::expect_used)]
fn tags(dir: &Path) -> String {
    let output = Command::new("git")
        .args(["tag", "-l"])
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout)
}

#[test]
fn the_checker_is_asked_what_it_said_of_each_patch() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repo(COVER_UNSENT, true);
    checkout(repo.path(), "b4/probe");
    // b4 0.16+ warns on single-patch series whose commit has no body when a cover exists.
    git(
        repo.path(),
        &[
            "commit",
            "--amend",
            "-q",
            "-m",
            "frobnicator: check the return value",
            "-m",
            "Check the return value before returning.",
        ],
    );
    // b4 is told to check each patch with a checker of the test's own, kept outside the
    // repository: it says of any patch an error on line 1 of `a.c` and a warning on line 2.
    let checker = tempfile::tempdir().expect("a place for the checker");
    let script = checker.path().join("check");
    std::fs::write(
        &script,
        "#!/bin/sh
# Says of a patch what checkpatch would of it.
cat > /dev/null
echo 'a.c:1: ERROR: do not use C99 // comments'
echo 'a.c:2: WARNING: missing a blank line after declarations'
",
    )
    .expect("the checker is written");
    executable(&script);
    git(
        repo.path(),
        &[
            "config",
            "b4.prep-perpatch-check-cmd",
            &script.display().to_string(),
        ],
    );
    let home = tempfile::tempdir().expect("a home");
    let kept = kept_away(home.path());
    let env = within(&kept);

    let shown = run_from(repo.path(), &["check"], &[], &env);
    assert!(shown.status.success(), "{}", text(&shown.stderr));
    let said = text(&shown.stdout);
    assert!(
        said.contains("b4/probe, v1: what the checker said of 1 patch\n  ✗ ")
            && said.contains(
                " frobnicator: check the return value\n\
                 \x20     check: a.c:1: ERROR: do not use C99 // comments\n\
                 \x20     check: a.c:2: WARNING: missing a blank line after declarations\n\
                 \n  0 patches passed, 1 warning, 1 error\n",
            ),
        "{said}"
    );

    let document = json(&run_from(
        repo.path(),
        &["check", "--json", "b4/probe"],
        &[],
        &env,
    ));
    assert_eq!(
        (
            document["schema_version"].as_u64(),
            document["branch"].as_str(),
            document["version"].as_u64(),
        ),
        (
            Some(u64::from(loreroll_core::SCHEMA_VERSION)),
            Some("b4/probe"),
            Some(1)
        )
    );
    let patch = &document["checked"]["patches"][0];
    assert_eq!(patch["subject"], "frobnicator: check the return value");
    assert_eq!(
        patch["findings"][0],
        serde_json::json!({
            "level": "error",
            "checker": "check",
            "file": "a.c",
            "line": 1,
            "message": "ERROR: do not use C99 // comments",
        })
    );
    assert_eq!(
        document["checked"]["counted"],
        serde_json::json!({ "passed": 0, "warnings": 1, "errors": 1 })
    );

    let elsewhere = run_from(repo.path(), &["check", "b4/elsewhere"], &[], &env);
    assert_eq!(elsewhere.status.code(), Some(1));
    assert_eq!(
        text(&elsewhere.stderr),
        "loreroll: no series b4 prep manages is on a branch named `b4/elsewhere`\n"
    );

    // A series checked out nowhere is refused as `trailers` refuses it, said of its branch,
    // with `--json` too.
    let sent = repository::repo(COVER_SENT, true);
    for asked in [&["check"][..], &["check", "--json"][..]] {
        let refused = run_from(sent.path(), asked, &[], &env);
        assert_eq!(refused.status.code(), Some(1));
        assert!(refused.stdout.is_empty(), "{}", text(&refused.stdout));
        assert_eq!(
            text(&refused.stderr),
            "loreroll: b4/probe: is checked out in no work tree, and `b4` works on a branch \
             where it is checked out\n"
        );
    }
}

#[test]
fn the_cover_letter_is_read_and_b4_collects_into_it_and_opens_it_when_asked() {
    if !has(&["b4", "--version"]) || !has(&["git", "filter-repo", "--version"]) {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let repo = repo(COVER_UNSENT, true);
    checkout(repo.path(), "b4/probe");
    git(
        repo.path(),
        &[
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ],
    );
    let home = tempfile::tempdir().expect("a home");
    let kept = kept_away(home.path());
    let env = within(&kept);

    // Read only: the letter names no one yet, and what may be done is offered.
    let read = run_from(repo.path(), &["edit-cover"], &[], &env);
    assert!(read.status.success(), "{}", text(&read.stderr));
    let said = text(&read.stdout);
    assert!(
        said.starts_with("b4/probe, v1: the cover letter names no one yet.\n"),
        "{said}"
    );
    assert!(
        said.contains(
            "To have b4 collect into the letter whom the patches name: `loreroll \
             edit-cover --collect b4/probe`.\n"
        ) && said.ends_with(
            "To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.\n"
        ),
        "{said}"
    );
    let document = json(&run_from(repo.path(), &["edit-cover", "--json"], &[], &env));
    assert_eq!(document["recipients"], serde_json::json!([]));
    assert_eq!(document["done"], serde_json::json!([]));
    assert_eq!(document["b4"], serde_json::Value::Null);
    assert_eq!(
        document["collect"]["steps"][0]["argv"],
        serde_json::json!(["b4", "prep", "--auto-to-cc"])
    );
    assert_eq!(
        document["edit"]["argv"],
        serde_json::json!(["b4", "prep", "--edit-cover"])
    );

    // b4 collected into the letter whom the series is configured to go to.
    let collected = run_from(repo.path(), &["edit-cover", "--collect"], &[], &env);
    assert!(collected.status.success(), "{}", text(&collected.stderr));
    let said = text(&collected.stdout);
    assert!(
        said.contains(
            "b4/probe, v1: the cover letter names, as it goes out:\n\
             \x20 To: Series List <series@example.org>\n"
        ) && said.contains("+ To: Series List <series@example.org>"),
        "{said}"
    );
    assert!(!said.contains("--collect"), "{said}");
    assert!(
        said.ends_with(
            "To open the letter in the editor: `loreroll edit-cover --edit b4/probe`.\n"
        ),
        "{said}"
    );

    // The editor, stood in for by a program that names whom the letter copies.
    let stand_in = tempfile::tempdir().expect("a place for the editor");
    let script = stand_in.path().join("editor");
    std::fs::write(
        &script,
        "#!/bin/sh
# Stands in for the editor: names whom the letter copies.
for file; do :; done
printf '\\nCc: Dev <dev@example.org>\\n' >> \"$file\"
",
    )
    .expect("the editor is written");
    executable(&script);
    let mut with_editor = kept_away(home.path());
    with_editor.push((String::from("EDITOR"), script.display().to_string()));
    let env = within(&with_editor);
    let edited = run_from(repo.path(), &["edit-cover", "--edit"], &[], &env);
    assert!(edited.status.success(), "{}", text(&edited.stderr));
    let said = text(&edited.stdout);
    assert!(
        said.contains("  To: Series List <series@example.org>\n  Cc: Dev <dev@example.org>\n")
            && !said.contains("To open the letter in the editor"),
        "{said}"
    );
    let document = json(&run_from(repo.path(), &["edit-cover", "--json"], &[], &env));
    assert_eq!(
        document["recipients"],
        serde_json::json!([
            { "tag": "to", "address": "Series List <series@example.org>" },
            { "tag": "cc", "address": "Dev <dev@example.org>" },
        ])
    );
}

#[test]
fn a_persons_exported_git_configuration_stays_whole_under_the_editors_takeover() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repo(COVER_UNSENT, true);
    checkout(repo.path(), "b4/probe");
    git(
        repo.path(),
        &[
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ],
    );
    // The editor writes down what git tells it of three settings: two of the person's,
    // exported as git takes them, and the editor's own, as loreroll hands it to b4. The
    // person's are of loreroll's own section: b4 goes by the person's address in saying whose
    // series it is.
    let stand_in = tempfile::tempdir().expect("a place for the editor");
    let script = stand_in.path().join("editor");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh
# Stands in for the editor: says what git tells it of three settings, and names whom the letter copies.
for file; do :; done
{{ git config --get loreroll.persons-own || true; git config --get loreroll.persons-other || true; git config --get core.editor || true; }} > '{}/heard'
printf '\\nCc: Dev <dev@example.org>\\n' >> \"$file\"
",
            stand_in.path().display()
        ),
    )
    .expect("the editor is written");
    executable(&script);
    let home = tempfile::tempdir().expect("a home");
    let mut exported = kept_away(home.path());
    exported.push((String::from("EDITOR"), script.display().to_string()));
    exported.extend(
        [
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "loreroll.persons-own"),
            ("GIT_CONFIG_VALUE_0", "kept"),
            ("GIT_CONFIG_KEY_1", "loreroll.persons-other"),
            ("GIT_CONFIG_VALUE_1", "kept too"),
        ]
        .map(|(name, value)| (String::from(name), String::from(value))),
    );
    let env = within(&exported);

    let edited = run_from(repo.path(), &["edit-cover", "--edit"], &[], &env);
    assert!(edited.status.success(), "{}", text(&edited.stderr));
    assert!(
        text(&edited.stdout).contains("Cc: Dev <dev@example.org>"),
        "the letter is as the editor left it: {}",
        text(&edited.stdout)
    );

    // The person's two entries are where b4 and the editor find them, and the editor's own
    // comes last: it is the one in force.
    let heard =
        std::fs::read_to_string(stand_in.path().join("heard")).expect("the editor heard git");
    assert_eq!(heard, format!("kept\nkept too\n{}\n", script.display()));
}

#[test]
fn what_would_go_out_is_shown_with_the_commands_that_would_send_it_and_nothing_is_sent() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let repo = repo(COVER_UNSENT, true);
    checkout(repo.path(), "b4/probe");
    git(
        repo.path(),
        &[
            "config",
            "b4.send-series-to",
            "Series List <series@example.org>",
        ],
    );
    let home = tempfile::tempdir().expect("a home");
    let kept = kept_away(home.path());
    let env = within(&kept);

    // With no key to sign with, b4 writes nothing out unless told not to sign.
    let refused = run_from(repo.path(), &["preview"], &[], &env);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty(), "{}", text(&refused.stdout));
    assert!(
        text(&refused.stderr).contains("no key configured"),
        "{}",
        text(&refused.stderr)
    );

    let shown = run_from(repo.path(), &["preview", "--no-sign"], &[], &env);
    assert!(shown.status.success(), "{}", text(&shown.stderr));
    let said = text(&shown.stdout);
    // A single patch goes out without a cover letter.
    assert!(
        said.starts_with(concat!(
            "b4/probe, v1: 1 message as they would go out, not signed as asked\n",
            "  0001-frobnicator-check-the-return-value.eml  [PATCH] frobnicator: check the ",
            "return value\n",
            "    to: Series List <series@example.org>\n",
            "\n",
            "Nothing was sent: loreroll never sends. To send, run b4 yourself, in ",
        )),
        "{said}"
    );
    assert!(
        said.ends_with(&format!(
            concat!(
                "{}:\n  b4 send --reflect --no-sign  to you alone first\n  b4 send --no-sign",
                "            to everyone they are addressed to\n",
            ),
            repo.path().display()
        )),
        "{said}"
    );

    // The message whole, and the commands that would send it.
    let document = json(&run_from(
        repo.path(),
        &["preview", "--json", "--no-sign"],
        &[],
        &env,
    ));
    assert_eq!(document["sign"], "not");
    assert_eq!(
        (
            document["schema_version"].as_u64(),
            document["branch"].as_str(),
            document["version"].as_u64(),
            document["messages"].as_array().expect("messages").len(),
        ),
        (
            Some(u64::from(loreroll_core::SCHEMA_VERSION)),
            Some("b4/probe"),
            Some(1),
            1
        )
    );
    let patch = &document["messages"][0];
    assert_eq!(patch["name"], "0001-frobnicator-check-the-return-value.eml");
    assert_eq!(
        patch["subject"],
        "[PATCH] frobnicator: check the return value"
    );
    assert_eq!(
        patch["to"],
        serde_json::json!(["Series List <series@example.org>"])
    );
    let whole = patch["text"].as_str().expect("the message whole");
    assert!(
        whole.starts_with("From: Probe <probe@example.org>"),
        "{whole}"
    );
    assert!(whole.contains("diff --git a/a.c b/a.c"), "{whole}");
    assert_eq!(
        document["commands"],
        serde_json::json!({
            "cwd": repo.path(),
            "to_myself": "b4 send --reflect --no-sign",
            "to_everyone": "b4 send --no-sign",
        })
    );
    assert!(
        document["b4"]
            .as_str()
            .expect("b4 said something")
            .contains("DRYRUN: Would have sent 1 message"),
        "{document}"
    );
    assert!(tags(repo.path()).is_empty(), "no tag was made");

    // Sending is the person's own doing: no flag of loreroll's sends, and the command that
    // once sent says so, with where to look over what would go out.
    let refusal_of = |args: &[&str]| {
        let refused = run_from(repo.path(), args, &[], &env);
        assert_eq!(refused.status.code(), Some(2), "{args:?}");
        assert!(refused.stdout.is_empty(), "{args:?}");
        text(&refused.stderr)
    };
    for args in [
        &["send"][..],
        &["send", "--json"],
        &["send", "--reflect"],
        &["send", "--live"],
    ] {
        assert!(
            refusal_of(args).starts_with(
                "loreroll: loreroll sends nothing: `preview` shows what would go out and spells \
                 the b4 command to run yourself"
            ),
            "{args:?}"
        );
    }
    for flag in ["--reflect", "--live"] {
        assert!(
            refusal_of(&["preview", flag])
                .starts_with(&format!("loreroll: unknown option `{flag}`")),
            "{flag}"
        );
    }
    assert!(tags(repo.path()).is_empty(), "no tag was made");
}
