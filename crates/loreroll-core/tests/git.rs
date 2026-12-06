//! A repository on this machine, with `git` and `b4` as they really are.

use std::path::Path;
use std::process::{Command, Output};

use loreroll_core::Error;
use loreroll_core::b4::{Refusal, show_info};
use loreroll_core::git::Git;
use tempfile::TempDir;

const EMAIL: &str = "probe@example.org";
/// A cover letter commit as b4 writes it.
const COVER: &str = "probe: a series

The series does a thing.

# A note to the person writing it.

Signed-off-by: Probe <probe@example.org>

--- b4-submit-tracking ---
# This section is used internally by b4 prep for tracking purposes.
{
  \"series\": {
    \"revision\": 2,
    \"change-id\": \"20261207-probe-dfecd3601f64\",
    \"prefixes\": []
  }
}
";

/// A repository of its own, with a home of its own: nothing in it is the person's.
struct Repo {
    dir: TempDir,
    home: TempDir,
}

impl Repo {
    #[allow(clippy::expect_used)]
    fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().expect("a repository"),
            home: tempfile::tempdir().expect("a home"),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Probe"]);
        repo.git(&["config", "user.email", EMAIL]);
        repo
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// What stands between a command here and the person's own configuration and network.
    fn kept_away(&self, command: &mut Command) {
        let home = self.home.path();
        command
            .current_dir(self.path())
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("EDITOR", "true")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            // Anything that would reach the archive fails at once instead.
            .env("http_proxy", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("HTTPS_PROXY", "http://127.0.0.1:9");
    }

    /// `git` as a person runs it here, and what it wrote.
    fn git(&self, args: &[&str]) -> String {
        self.git_as(args, &[])
    }

    /// The same, committed by someone else when the environment says so.
    #[allow(clippy::expect_used)]
    fn git_as(&self, args: &[&str], env: &[(&str, &str)]) -> String {
        let mut command = Command::new("git");
        command.args(args).envs(env.iter().copied());
        self.kept_away(&mut command);
        let output = command.output().expect("git runs");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success(),
            "git {} was refused: {said}",
            args.join(" ")
        );
        said.trim_end().to_string()
    }

    /// Commits everything that changed, with `message`, and names the commit.
    fn commit_as(&self, message: &str, env: &[(&str, &str)]) -> String {
        self.git_as(&["commit", "-q", "--allow-empty", "-am", message], env);
        self.git(&["rev-parse", "HEAD"])
    }

    fn commit(&self, message: &str) -> String {
        self.commit_as(message, &[])
    }

    #[allow(clippy::expect_used)]
    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).expect("the file is written");
    }

    /// The repository as loreroll reads it.
    #[allow(clippy::expect_used)]
    fn opened(&self) -> Git {
        Git::at(self.path())
            .expect("the repository is found")
            .setting("HOME", self.home.path())
            .setting("XDG_CONFIG_HOME", self.home.path().join(".config"))
            .setting("GIT_CONFIG_GLOBAL", "/dev/null")
            .setting("GIT_CONFIG_NOSYSTEM", "1")
            .setting("http_proxy", "http://127.0.0.1:9")
            .setting("https_proxy", "http://127.0.0.1:9")
            .setting("HTTPS_PROXY", "http://127.0.0.1:9")
    }

    /// `b4` as a person runs it here.
    #[allow(clippy::expect_used)]
    fn b4(&self, args: &[&str]) -> Output {
        let mut command = Command::new("b4");
        command.args(args);
        self.kept_away(&mut command);
        command.output().expect("b4 runs")
    }

    /// A base commit on `main`, then a series of two patches on `b4/probe`. Returns the two
    /// commits that bracket the series: the base, and the cover letter.
    fn series(&self) -> (String, String) {
        self.write("a.c", "a\n");
        self.git(&["add", "."]);
        let base = self.commit("base: start");
        self.git(&["checkout", "-q", "-b", "b4/probe"]);
        let cover = self.commit(COVER);
        self.write("a.c", "a\nint ret;\n");
        self.commit("probe: add a variable");
        self.write("a.c", "a\nint ret;\nreturn ret;\n");
        self.commit("probe: return it");
        self.git(&["checkout", "-q", "main"]);
        (base, cover)
    }
}

#[test]
fn a_directory_outside_a_repository_is_refused() {
    let dir = tempfile::tempdir().expect("a directory");

    let refused = Git::at(dir.path()).expect_err("no repository here");

    let Error::Command { command, .. } = refused else {
        panic!("{refused}")
    };
    assert_eq!(command, "git rev-parse --show-toplevel");
}

#[test]
fn the_cover_letter_and_the_patches_are_read_from_the_branch() {
    let repo = Repo::new();
    let (base, cover) = repo.series();
    let git = repo.opened();

    let read = git
        .cover_of("b4/probe")
        .expect("the branch is asked about")
        .expect("b4 manages the branch");

    assert_eq!(read.commit, cover);
    // The letter as it goes out: the note is gone, the paragraphs stay apart.
    assert_eq!(
        read.lines,
        [
            "probe: a series",
            "",
            "The series does a thing.",
            "",
            "Signed-off-by: Probe <probe@example.org>",
        ]
    );
    assert_eq!(read.tracking.series.revision, 2);
    assert_eq!(
        read.tracking.series.change_id.as_deref(),
        Some("20261207-probe-dfecd3601f64")
    );
    assert!(read.tracking.series.prefixes.is_empty());

    let commits = git
        .commits(&format!("{cover}..b4/probe"))
        .expect("the patches are listed");
    let subjects: Vec<&str> = commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects, ["probe: add a variable", "probe: return it"]);
    assert_eq!(commits[0].author, "Probe <probe@example.org>");
    assert_eq!(commits[0].parents, [cover.as_str()]);
    assert_eq!(commits[1].parents, [commits[0].id.as_str()]);
    // The cover letter stands on the base commit.
    let alone = git
        .commits(&format!("{base}..{cover}"))
        .expect("the cover letter is listed");
    assert_eq!(alone[0].parents, [base.as_str()]);
    assert_eq!(alone[0].subject, "probe: a series");

    // A branch with no cover letter is not one b4 manages.
    assert_eq!(git.cover_of("main").expect("asked"), None);
}

#[test]
fn a_cover_letter_committed_by_someone_else_does_not_make_a_branch_managed() {
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    repo.commit("base: start");
    // Someone else's series is in the history of this branch, as when it is built on it.
    repo.git(&["checkout", "-q", "-b", "topic"]);
    let foreign = repo.commit_as(
        COVER,
        &[
            ("GIT_COMMITTER_NAME", "Someone Else"),
            ("GIT_COMMITTER_EMAIL", "someone-else@example.org"),
        ],
    );
    repo.commit("topic: build on it");

    let git = repo.opened();
    assert_eq!(git.cover_of("topic").expect("asked"), None);

    // With no address to go by, every committer's cover letter counts.
    repo.git(&["config", "--unset", "user.email"]);
    assert_eq!(git.user_email().expect("asked"), None);
    let read = git
        .cover_of("topic")
        .expect("asked")
        .expect("nothing tells the committer apart");
    assert_eq!(read.commit, foreign);
}

#[test]
fn a_branch_whose_tracking_is_damaged_names_itself() {
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/damaged"]);
    let damaged =
        "probe\n\n--- b4-submit-tracking ---\n# used internally\n{ not json\n".to_string();
    repo.commit(&damaged);

    let refused = repo
        .opened()
        .cover_of("b4/damaged")
        .expect_err("the tracking is not b4's");

    assert!(
        matches!(&refused, Error::Branch { branch, message } if branch == "b4/damaged" && message.contains("not JSON")),
        "{refused}"
    );
}

#[test]
fn b4_and_git_agree_on_what_the_branch_holds() {
    if Command::new("b4").arg("--version").output().is_err() {
        eprintln!("b4 is not installed here: nothing to compare with");
        return;
    }
    let repo = Repo::new();
    repo.write("a.c", "a\n");
    repo.git(&["add", "."]);
    let base = repo.commit("base: start");
    let made = repo.b4(&["-q", "prep", "-n", "probe", "-f", "main"]);
    if !made.status.success() {
        eprintln!(
            "b4 prep does not run here: {}",
            String::from_utf8_lossy(&made.stderr)
        );
        return;
    }
    repo.write("a.c", "a\nint ret;\n");
    let _first = repo.commit("probe: add a variable");
    repo.write("a.c", "a\nint ret;\nreturn ret;\n");
    let tip = repo.commit("probe: return it");
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();

    let said = show_info(&git, "b4/probe").expect("b4 says what the branch holds");
    let read = git
        .cover_of("b4/probe")
        .expect("asked")
        .expect("b4 manages the branch");

    assert_eq!(said.branch, "b4/probe");
    assert_eq!(said.revision, Some(read.tracking.series.revision));
    assert_eq!(said.change_id, read.tracking.series.change_id);
    assert_eq!(said.base_commit.as_deref(), Some(base.as_str()));
    assert_eq!(said.start_commit.as_deref(), Some(read.commit.as_str()));
    assert_eq!(said.end_commit.as_deref(), Some(tip.as_str()));
    assert_eq!(
        said.commits
            .iter()
            .map(|(_, subject)| subject.as_str())
            .collect::<Vec<_>>(),
        ["probe: return it", "probe: add a variable"]
    );
    assert!(said.needs_editing, "the cover letter still says EDITME");
    assert_eq!(said.cover_strategy.as_deref(), Some("commit"));
    assert!(matches!(show_info(&git, "main"), Err(Refusal::NotManaged)));

    // b4 reads a branch only from a work tree without uncommitted changes, which is what a
    // person editing patches has. Git still tells.
    repo.write("a.c", "a\nuncommitted\n");
    assert!(matches!(show_info(&git, "b4/probe"), Err(Refusal::Dirty)));
    assert_eq!(
        git.cover_of("b4/probe")
            .expect("asked")
            .map(|read| read.commit),
        Some(read.commit.clone())
    );
}
