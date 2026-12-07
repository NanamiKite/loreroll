//! A repository with a series b4 prep manages, and what a run needs to see none of the
//! person's own files.
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// The cover letter as b4 leaves it once v1 was sent: working towards v2, and remembering
/// that v1 went out under the patch's Message-ID.
pub const COVER_SENT: &str = "frobnicator: check the return value

A series.

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 2,
    \"change-id\": \"20261207-frobnicator-dfecd3601f64\",
    \"prefixes\": [],
    \"history\": {\"v1\": [\"p1@example.org\"]}
  }
}
";

/// The cover letter as b4 writes it before anything was sent.
pub const COVER_UNSENT: &str = "frobnicator: check the return value

A series.

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 1,
    \"change-id\": \"20261207-frobnicator-dfecd3601f64\",
    \"prefixes\": []
  }
}
";

/// A repository with a series on `b4/probe`: the cover letter `cover`, and when `patched` a
/// patch that changes `a.c` as the mail in `mbox::thread` does. `main` is left checked out.
#[allow(clippy::expect_used)]
pub fn repo(cover: &str, patched: bool) -> TempDir {
    let dir = tempfile::tempdir().expect("a repository");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .expect("git runs");
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        assert!(
            output.status.success(),
            "git {} was refused: {}{}",
            args.join(" "),
            said(&output.stdout),
            said(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Probe"]);
    git(&["config", "user.email", "probe@example.org"]);
    std::fs::write(dir.path().join("a.c"), "\treturn 0;\n}\n").expect("a.c is written");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base: start"]);
    git(&["checkout", "-q", "-b", "b4/probe"]);
    std::fs::write(dir.path().join("cover.txt"), cover).expect("the letter is written");
    git(&["commit", "-q", "--allow-empty", "-F", "cover.txt"]);
    std::fs::remove_file(dir.path().join("cover.txt")).expect("the letter leaves nothing behind");
    if patched {
        std::fs::write(
            dir.path().join("a.c"),
            "\tint ret = frob_enable(f);\n\tif (ret)\n\t\treturn ret;\n\treturn 0;\n}\n",
        )
        .expect("a.c is changed");
        git(&["commit", "-q", "-am", "frobnicator: check the return value"]);
    }
    git(&["checkout", "-q", "main"]);
    dir
}

/// What a run needs to find `git` and `b4`, and to see none of the person's own files.
#[allow(clippy::expect_used)]
pub fn kept_away(home: &Path) -> Vec<(String, String)> {
    vec![
        (
            String::from("HOME"),
            home.to_str().expect("a path of text").to_string(),
        ),
        (String::from("PATH"), std::env::var("PATH").expect("a path")),
        (String::from("GIT_CONFIG_GLOBAL"), String::from("/dev/null")),
        (String::from("GIT_CONFIG_NOSYSTEM"), String::from("1")),
    ]
}

/// Has `branch` checked out in the repository: the work tree the person rerolls in has it
/// so.
#[allow(clippy::expect_used)]
pub fn checkout(dir: &Path, branch: &str) {
    let output = Command::new("git")
        .args(["checkout", "-q", branch])
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    let said = |bytes: &[u8]| text_of(bytes);
    assert!(
        output.status.success(),
        "git checkout {branch} was refused: {}{}",
        said(&output.stdout),
        said(&output.stderr)
    );
}

/// What the last commit of `branch` says.
#[allow(clippy::expect_used)]
pub fn said_of(dir: &Path, branch: &str) -> String {
    let output = Command::new("git")
        .args(["log", "-1", "--format=%B", branch])
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git log {branch} was refused: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    text_of(&output.stdout)
}

/// Whether `program` runs here.
#[allow(clippy::expect_used)]
pub fn has(program: &[&str]) -> bool {
    let [name, args @ ..] = program else {
        return false;
    };
    Command::new(name)
        .args(args)
        .output()
        .expect("the program is looked for")
        .status
        .success()
}

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
