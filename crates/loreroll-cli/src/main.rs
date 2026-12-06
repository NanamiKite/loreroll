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
            let _ = writeln!(err, "loreroll: {sentence}\n\n{}", args::HELP);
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
    let revalidate = || {
        if open.refresh {
            Revalidate::Always
        } else {
            Revalidate::WhenStale
        }
    };
    if !open.json && io::stdout().is_terminal() {
        let cache = Arc::new(open.cache_dir.as_deref().map(Cache::at));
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
    let cache = open.cache_dir.as_deref().map(Cache::at);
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
    let _ = writeln!(err, "loreroll: {failure}");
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
