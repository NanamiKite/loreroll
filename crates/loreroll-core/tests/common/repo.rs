//! A repository of its own, with a home of its own: nothing in it is the person's.
#![allow(dead_code)]

use std::path::Path;
use std::process::{Command, Output};

use loreroll_core::git::Git;
use tempfile::TempDir;

pub const EMAIL: &str = "probe@example.org";
pub const OTHER_EMAIL: &str = "someone-else@example.org";

/// A cover letter commit as b4 writes it.
pub const COVER: &str = "probe: a series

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

pub struct Repo {
    dir: TempDir,
    home: TempDir,
}

impl Repo {
    #[allow(clippy::expect_used)]
    pub fn new() -> Self {
        let repo = Self {
            dir: tempfile::tempdir().expect("a repository"),
            home: tempfile::tempdir().expect("a home"),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Probe"]);
        repo.git(&["config", "user.email", EMAIL]);
        repo
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// What stands between a command here and the person's own configuration and network.
    pub fn kept_away(&self, command: &mut Command) {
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
    pub fn git(&self, args: &[&str]) -> String {
        self.git_as(args, &[])
    }

    /// The same, committed by someone else when the environment says so.
    #[allow(clippy::expect_used)]
    pub fn git_as(&self, args: &[&str], env: &[(&str, &str)]) -> String {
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
    pub fn commit_as(&self, message: &str, env: &[(&str, &str)]) -> String {
        self.git_as(&["commit", "-q", "--allow-empty", "-am", message], env);
        self.git(&["rev-parse", "HEAD"])
    }

    pub fn commit(&self, message: &str) -> String {
        self.commit_as(message, &[])
    }

    #[allow(clippy::expect_used)]
    pub fn write(&self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).expect("the file is written");
    }

    /// The repository as loreroll reads it.
    #[allow(clippy::expect_used)]
    pub fn opened(&self) -> Git {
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
    pub fn b4(&self, args: &[&str]) -> Output {
        let mut command = Command::new("b4");
        command.args(args);
        self.kept_away(&mut command);
        command.output().expect("b4 runs")
    }

    /// A base commit on `main`, then a series of two patches on `b4/probe`. Returns the two
    /// commits that bracket the series: the base, and the cover letter.
    pub fn series(&self) -> (String, String) {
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

    /// A first commit on `main`, and names it.
    pub fn base(&self) -> String {
        self.write("a.c", "a\n");
        self.git(&["add", "."]);
        self.commit("base: start")
    }

    /// A series on `branch`: the cover letter, then one patch for each of `patches`. Returns
    /// the cover letter commit, and leaves `main` checked out.
    pub fn series_on(&self, branch: &str, cover: &str, patches: &[&str]) -> String {
        self.git(&["checkout", "-q", "-b", branch]);
        let letter = self.commit(cover);
        for (at, subject) in patches.iter().enumerate() {
            self.write("a.c", &format!("a\nline {} of {subject}\n", at + 1));
            self.commit(subject);
        }
        self.git(&["checkout", "-q", "main"]);
        letter
    }
}
