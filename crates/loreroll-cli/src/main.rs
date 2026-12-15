mod args;
mod report;
mod tui;

#[cfg(test)]
mod fixture;

use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use loreroll_core::Error;
use loreroll_core::git::Git;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, load};
use loreroll_core::model::{AnchoredThread, ThreadOrigin};
use loreroll_core::review::{self, Sources};
use loreroll_core::store::Store;
use tui::render::printable;

use args::{Bench, Command, Open, Status};

/// Width of the text printed when there is no terminal to draw on.
const TEXT_WIDTH: u16 = 100;

/// What stopped the program.
#[derive(Debug)]
enum Failure {
    Core(Error),
    Io(io::Error),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Core(error)
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(sentence) => {
            let mut err = io::stderr().lock();
            let _ = writeln!(err, "loreroll: {}\n\n{}", printable(&sentence), args::HELP);
            return ExitCode::from(2);
        }
    };
    match command {
        Command::Help => print(args::HELP),
        Command::Version => print(concat!("loreroll ", env!("CARGO_PKG_VERSION"))),
        Command::Open(open) => open_thread(open),
        Command::Bench(bench) => open_bench(bench),
        Command::Status(status) => show_status(status),
    }
}

/// Brings the thread in and shows it: as the interface on a terminal, as JSON when asked,
/// as text otherwise.
fn open_thread(open: Open) -> ExitCode {
    // The thread cannot be read from a terminal. A read past the end of what was typed
    // waits for more instead of ending, and the interface would read the keys from the same
    // place: the thread has to be piped in.
    if matches!(open.source, ThreadOrigin::Stdin) && io::stdin().is_terminal() {
        let mut err = io::stderr().lock();
        let _ = writeln!(
            err,
            "loreroll: `-` reads the thread from standard input, which a terminal has nothing \
             to give: pipe the thread in"
        );
        return ExitCode::from(2);
    }
    let asks = asks_again(open.refresh);
    // Only a thread from the archive is cached. One read from a file or from standard input
    // needs no state file, and is not kept from being read by one that cannot be opened.
    let cache = match open.source {
        ThreadOrigin::Lore(_) => match cache_for(&open.cache_dir) {
            Ok(cache) => Some(cache),
            Err(error) => {
                return if open.json {
                    refused(&error.into())
                } else {
                    complain(&error.into())
                };
            }
        },
        _ => None,
    };
    if !open.json && io::stdout().is_terminal() {
        return match tui::run(
            Arc::new(LoreClient::new()),
            open.source,
            Arc::new(cache),
            asks,
        ) {
            Ok(outcome) => ended(outcome),
            Err(failure) => complain(&failure),
        };
    }
    let client = LoreClient::new();
    match load(&client, &open.source, cache.as_ref(), asks, &mut |_| {}) {
        Ok((thread, info)) => shown(&open, &thread, &info),
        Err(error) if open.json => refused(&error.into()),
        Err(error) => complain(&error.into()),
    }
}

/// Shows the workbench on a terminal: the series of the repository around the current
/// directory, each with the review of what it sent last. Without a terminal, they are told
/// of as `status` does.
fn open_bench(bench: Bench) -> ExitCode {
    if !io::stdout().is_terminal() {
        return show_status(Status {
            json: false,
            refresh: bench.refresh,
            cache_dir: bench.cache_dir,
        });
    }
    // Before the terminal is taken: the refusal is said on it as any other is.
    let cache = match cache_for(&bench.cache_dir) {
        Ok(cache) => cache,
        Err(error) => return complain(&error.into()),
    };
    let opened = std::env::current_dir()
        .map_err(Failure::from)
        .and_then(|dir| {
            tui::workbench(
                Arc::new(LoreClient::new()),
                dir,
                bench.branch,
                cache,
                bench.refresh,
            )
        });
    match opened {
        Ok(outcome) => ended(outcome),
        Err(failure) => complain(&failure),
    }
}

/// The status the shell is given for how the interface ended.
fn ended(outcome: tui::Outcome) -> ExitCode {
    match outcome {
        tui::Outcome::Quit => ExitCode::SUCCESS,
        // As for any program a signal stops, so that scripts see one.
        tui::Outcome::Signal(signal) => ExitCode::from((128 + signal).clamp(128, 255) as u8),
    }
}

/// Where copies of threads are kept and what the cache knows of them: the directory given, or
/// else the user's cache directory, with the user's state file as the index of it either way.
/// `Err` when that cannot be opened: nothing would be cached, no tick kept and no pause
/// remembered, which is heard rather than passed over.
fn cache_for(dir: &Option<PathBuf>) -> Result<Cache, Error> {
    match dir {
        Some(dir) => Ok(Cache::new(dir, Store::user()?)),
        None => Cache::user(),
    }
}

/// When a thread the cache holds is asked about again.
fn asks_again(refresh: bool) -> Revalidate {
    if refresh {
        Revalidate::Always
    } else {
        Revalidate::WhenStale
    }
}

/// Reads the series around the current directory and tells of each what b4 and the archive
/// say: as JSON when asked, as text otherwise.
fn show_status(asked: Status) -> ExitCode {
    let survey = match survey(&asked) {
        Ok(survey) => survey,
        Err(failure) => return complain(&failure),
    };
    let series = survey
        .workspace
        .series
        .iter()
        .zip(&survey.read)
        .map(|(series, read)| report::Found::of(series, read, &survey.workspace.root, asked.json))
        .collect();
    let unreadable = survey
        .workspace
        .unreadable
        .iter()
        .map(|unreadable| report::Unreadable {
            branch: &unreadable.branch,
            reason: &unreadable.reason,
        })
        .collect();
    let status = report::Status::new(
        &survey.workspace.root,
        survey.workspace.current.as_deref(),
        series,
        unreadable,
    );
    tell(asked.json, || status.json(), status.text())
}

/// The repository around the current directory, with what was read of each of its series.
struct Survey {
    workspace: local::Workspace,
    /// Of each series, in the workspace's order.
    read: Vec<report::Read>,
}

fn survey(asked: &Status) -> Result<Survey, Failure> {
    // Before git and b4 are asked anything: a state file that cannot be opened is the end.
    let cache = cache_for(&asked.cache_dir)?;
    let git = Git::at(&std::env::current_dir()?)?;
    let mut workspace = local::find(&git)?;
    for series in &mut workspace.series {
        // What only b4 knows is asked of b4. A refusal stays with the series: the rest is
        // read all the same.
        let _ = local::ask(&git, series);
    }
    let client = LoreClient::new();
    let sources = Sources {
        git: &git,
        client: &client,
        cache: Some(&cache),
        store: Some(cache.store()),
        revalidate: asks_again(asked.refresh),
    };
    let mut read = Vec::new();
    for series in &workspace.series {
        read.push(read_series(series, &sources)?);
    }
    Ok(Survey { workspace, read })
}

/// The patches of the series and, when it sent a version, the review of the last one.
fn read_series(series: &Series, sources: &Sources<'_>) -> Result<report::Read, Failure> {
    // The tags say what was sent. The cover letter says where, and remembers versions the
    // tags do not.
    let sent = series.last_sent();
    let Some(version) = sent else {
        let patches = local::patches(sources.git, &series.patches)?;
        return Ok(report::Read::unreviewed(patches, None, None));
    };
    let reviewed = series
        .thread_of(version)
        .and_then(|where_at| review::review(series, version, &where_at, sources, &mut |_| {}));
    Ok(match reviewed {
        Ok(review) => report::Read::reviewed(review),
        Err(error) => {
            let patches = local::patches(sources.git, &series.patches)?;
            report::Read::unreviewed(patches, Some(version), Some(error.to_string()))
        }
    })
}

/// Tells of what came of a command: as one JSON document when asked for, as lines otherwise.
fn tell(
    json: bool,
    document: impl FnOnce() -> serde_json::Result<String>,
    lines: String,
) -> ExitCode {
    if json {
        match document() {
            Ok(text) => print(&text),
            Err(error) => complain(&io::Error::other(error).into()),
        }
    } else {
        show(&lines)
    }
}

fn shown(open: &Open, thread: &AnchoredThread, info: &LoadInfo) -> ExitCode {
    if open.json {
        return match report::opened(thread, &info.error) {
            Ok(document) => print(&document),
            Err(error) => complain(&io::Error::other(error).into()),
        };
    }
    show(&tui::render::dump(thread, TEXT_WIDTH))
}

/// The failure as JSON for whoever reads `--json`: the document says what went wrong, and
/// the status says that something did.
fn refused(failure: &Failure) -> ExitCode {
    match report::refused(failure) {
        Ok(text) => {
            let _ = print(&text);
            ExitCode::from(1)
        }
        Err(error) => complain(&io::Error::other(error).into()),
    }
}

fn complain(failure: &Failure) -> ExitCode {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "loreroll: {}", printable(&failure.to_string()));
    ExitCode::from(1)
}

/// Writes text out, with every control character but the line break and the tab written out
/// as text: mail is written by other people, and is not to give the terminal commands.
fn show(text: &str) -> ExitCode {
    print(&printable(text))
}

/// Writes what is given out as it is: a JSON document, with its control characters written
/// as JSON writes them, or text made printable already.
fn print(text: &str) -> ExitCode {
    let mut out = io::stdout().lock();
    let shown = writeln!(out, "{text}").and_then(|()| out.flush());
    if shown.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
