mod args;
mod report;
mod tui;

#[cfg(test)]
mod fixture;

use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;

use loreroll_core::Error;
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, load};
use loreroll_core::model::AnchoredThread;
use loreroll_core::model::ThreadOrigin;
use loreroll_core::store::Store;
use tui::render::printable;

use args::{Command, Open};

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
    let revalidate = || {
        if open.refresh {
            Revalidate::Always
        } else {
            Revalidate::WhenStale
        }
    };
    if !open.json && io::stdout().is_terminal() {
        let cache = Arc::new(cache_for(&open));
        return match tui::run(
            Arc::new(LoreClient::new()),
            open.source,
            cache,
            revalidate(),
        ) {
            Ok(tui::Outcome::Quit) => ExitCode::SUCCESS,
            Ok(tui::Outcome::Signal(signal)) => {
                ExitCode::from((128 + signal).clamp(128, 255) as u8)
            }
            Err(failure) => complain(&failure),
        };
    }
    let cache = cache_for(&open);
    let client = LoreClient::new();
    match load(
        &client,
        &open.source,
        cache.as_ref(),
        revalidate(),
        &mut |_| {},
    ) {
        Ok((thread, info)) => shown(&open, &thread, &info),
        Err(error) if open.json => refused(&error.into()),
        Err(error) => complain(&error.into()),
    }
}

/// Where copies of threads are kept, for a thread on the archive: the directory given, or
/// else the user's cache directory, with the user's state file as the index of it.
fn cache_for(open: &Open) -> Option<Cache> {
    if !matches!(open.source, ThreadOrigin::Lore(_)) {
        return None;
    }
    match &open.cache_dir {
        Some(dir) => Store::user().ok().map(|store| Cache::new(dir, store)),
        None => Cache::user(),
    }
}

fn shown(open: &Open, thread: &AnchoredThread, info: &LoadInfo) -> ExitCode {
    let text = if open.json {
        match report::opened(thread, &info.error) {
            Ok(text) => text,
            Err(error) => return complain(&io::Error::other(error).into()),
        }
    } else {
        tui::render::dump(thread, TEXT_WIDTH)
    };
    print(&text)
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

fn print(text: &str) -> ExitCode {
    let mut out = io::stdout().lock();
    let shown = writeln!(out, "{text}").and_then(|()| out.flush());
    if shown.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
