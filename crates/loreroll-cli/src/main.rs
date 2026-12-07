mod args;
mod report;
mod tui;

#[cfg(test)]
mod fixture;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::{ExitCode, Stdio};
use std::sync::Arc;
use std::time::Duration;

use loreroll_core::Error;
use loreroll_core::action;
use loreroll_core::b4::Refusal;
use loreroll_core::cover;
use loreroll_core::editor;
use loreroll_core::git::{Git, Said};
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, load};
use loreroll_core::model::{ActionPlan, ActionStep, AnchoredThread, LoreLocator, ThreadOrigin};
use loreroll_core::preflight;
use loreroll_core::review::{self, Mailbox, Sources};
use loreroll_core::send::{self, Whom};
use loreroll_core::store::Store;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;
use tui::render::printable;

use args::{Bench, Check, Command, EditCover, Open, Send, Status, Trailers};

/// Width of the text printed when there is no terminal to draw on.
const TEXT_WIDTH: u16 = 100;

/// What stopped the program.
#[derive(Debug)]
enum Failure {
    Core(Error),
    Io(io::Error),
    /// A sentence of loreroll's own.
    Said(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => write!(f, "{error}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Said(sentence) => write!(f, "{sentence}"),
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
        Command::Trailers(asked) => show_trailers(asked),
        Command::Check(asked) => show_check(asked),
        Command::EditCover(asked) => edit_cover(asked),
        Command::Send(asked) => send_series(asked),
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
        .map(|(series, read)| report::Found::of(series, read, &survey.workspace.root))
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

/// Asks b4 what the review of the version a series sent last collected, and has it add the
/// trailers when `--apply` is given: as JSON when asked for, as text otherwise.
fn show_trailers(asked: Trailers) -> ExitCode {
    let ToAsk {
        git,
        series,
        version,
        where_at,
        mailbox,
    } = match asked_of(&asked) {
        Ok(to_ask) => to_ask,
        Err(failure) => return complain(&failure),
    };
    // b4 reads the mail from a room of the command's, and with --apply rewrites the commits:
    // a signal that lands meanwhile is answered once b4 ended and the room went with it.
    let held = match Held::off() {
        Ok(held) => held,
        Err(failure) => return complain(&failure),
    };
    let told = review::trailers(&series, &mailbox, &git, asked.apply).map(|collected| {
        let told = report::Trailers::of(&series.branch, version, &where_at.msgid, &collected);
        tell(asked.json, || told.json(), told.text())
    });
    drop(mailbox);
    held.answer(told.unwrap_or_else(|failure| complain(&failure.into())))
}

/// What the trailers are asked of b4 from.
struct ToAsk {
    git: Git,
    series: Series,
    /// The version whose review collected them.
    version: u32,
    where_at: LoreLocator,
    /// The mail of its thread, written out where b4 reads it.
    mailbox: Mailbox,
}

/// Finds the series `branch` names, or the one committed to last, and writes the thread of
/// the version it sent last out where b4 reads it.
fn asked_of(asked: &Trailers) -> Result<ToAsk, Failure> {
    let cache = cache_for(&asked.cache_dir)?;
    let git = Git::at(&std::env::current_dir()?)?;
    let workspace = local::find(&git)?;
    let series = the_series(&workspace, asked.branch.as_deref())?.clone();
    // b4 reads the trailers from the thread of the version sent last.
    let version = series.last_sent().ok_or_else(|| {
        Failure::Said(format!(
            "{} has not been sent yet: there is no review to collect trailers from",
            series.branch
        ))
    })?;
    let where_at = series.thread_of(version)?;
    // The thread is brought in as the review brings it, so that b4 reads what loreroll
    // holds of it.
    load(
        &LoreClient::new(),
        &ThreadOrigin::Lore(where_at.clone()),
        Some(&cache),
        asks_again(asked.refresh),
        &mut |_| {},
    )?;
    let mailbox = review::mailbox(&cache, &where_at)?;
    Ok(ToAsk {
        git,
        series,
        version,
        where_at,
        mailbox,
    })
}

/// Why b4 could not do what was asked of the series on `branch`, said of that branch.
fn refused_of(branch: &str, refusal: Refusal) -> Failure {
    Failure::Said(format!("{branch}: {refusal}"))
}

/// Asks b4 what the checker said of the patches of a series, and tells of it: as JSON when
/// asked, as text otherwise.
fn show_check(asked: Check) -> ExitCode {
    let (git, series) = match series_at(asked.branch.as_deref()) {
        Ok(found) => found,
        Err(failure) => return complain(&failure),
    };
    let checked = match preflight::check(&git, &series) {
        Ok(checked) => checked,
        Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
    };
    let told = report::Check::of(&series, &checked);
    tell(asked.json, || told.json(), told.text())
}

/// Tells whom the cover letter of a series names; has b4 collect into the letter, and opens
/// it in the editor, as asked for: as JSON when asked, as text otherwise.
fn edit_cover(asked: EditCover) -> ExitCode {
    // b4 rewrites the letter, and the editor has the terminal: a signal that lands meanwhile
    // is theirs, and is answered once the command is done.
    let held = match Held::off() {
        Ok(held) => held,
        Err(failure) => return complain(&failure),
    };
    let code = edited_cover(asked);
    held.answer(code)
}

fn edited_cover(asked: EditCover) -> ExitCode {
    let branch = asked.branch.clone();
    let (git, series) = match series_at(branch.as_deref()) {
        Ok(found) => found,
        Err(failure) => return complain(&failure),
    };
    let editor = editor::of(&git, std::env::var_os("EDITOR").as_deref());
    let mut said = Vec::new();
    let mut done = Vec::new();
    if asked.collect {
        let plan = match cover::collect(&series) {
            Ok(plan) => plan,
            Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
        };
        match ran(&plan, git.environment()) {
            Ok(words) => said.push(words),
            Err(failure) => return complain(&failure),
        }
        done.push("collect");
    }
    if asked.edit {
        let step = match cover::edit(&series, &editor) {
            Ok(step) => step,
            Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
        };
        if let Err(failure) = at_terminal(&step, git.environment()) {
            return complain(&failure);
        }
        done.push("edit");
    }
    // The letter as it is now: b4 or the editor may have changed whom it names.
    let series = if done.is_empty() {
        series
    } else {
        match series_at(branch.as_deref()) {
            Ok((_, series)) => series,
            Err(failure) => return complain(&failure),
        }
    };
    let said = (!said.is_empty()).then(|| said.join("\n"));
    let told = report::Cover::of(&series, &editor, done, said);
    tell(asked.json, || told.json(), told.text())
}

/// Shows what would go out for a series, the messages as b4 would send them, and sends them
/// only where the terminal is asked first: as JSON when asked, as text otherwise. Nothing is
/// sent with `--json`.
fn send_series(asked: Send) -> ExitCode {
    // From the room b4 writes into to b4 asking on the terminal, a signal that lands is held
    // off: it is answered once what the command holds went with it.
    let mut held = match Held::off() {
        Ok(held) => held,
        Err(failure) => return complain(&failure),
    };
    let (git, series) = match series_at(asked.branch.as_deref()) {
        Ok(found) => found,
        Err(failure) => return held.answer(complain(&failure)),
    };
    let code = written_out(&asked, &git, &series, &mut held);
    held.answer(code)
}

fn written_out(asked: &Send, git: &Git, series: &Series, held: &mut Held) -> ExitCode {
    // Sent from nowhere but the terminal, where what goes out is seen and said so: said
    // before b4 is asked to write anything out.
    if asked.whom.is_some() && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        return complain(&Failure::Said(String::from(
            "sending needs the terminal, to ask first: nothing was sent. `loreroll send` \
             shows the messages as they would go out, and sends nothing",
        )));
    }
    // Where the series stands before b4 is asked to write its messages out: what goes out is
    // to be what was written out and looked over, and b4 sends the series as the repository
    // holds it then.
    let before = match asked.whom {
        Some(_) => match send::Standing::of(git, series) {
            Ok(stood) => Some(stood),
            Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
        },
        None => None,
    };
    let preview = match send::preview(git, series, asked.sign) {
        Ok(preview) => preview,
        Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
    };
    // b4 takes a while: the series is to stand as it did when b4 was asked, or the messages
    // were written out for no one series.
    let stood = match before {
        Some(before) => match send::stood_while_writing(before, send::Standing::of(git, series)) {
            Ok(stood) => Some(stood),
            Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
        },
        None => None,
    };
    let told = match report::Preview::of(series, &preview, asked.sign) {
        Ok(told) => told,
        Err(error) => return complain(&error.into()),
    };
    let Some(whom) = asked.whom else {
        return tell(asked.json, || told.json(), told.text());
    };
    let step = match send::step(series, whom, asked.sign) {
        Ok(step) => step,
        Err(refusal) => return complain(&refused_of(&series.branch, refusal)),
    };
    let goes_to = match whom {
        Whom::Myself => "you alone",
        Whom::Everyone => "everyone they are addressed to",
    };
    {
        let mut out = io::stdout().lock();
        let _ = writeln!(
            out,
            "{}\n\nThey go to {goes_to}:\n    {}\n\nb4 asks once more before anything leaves.\nSend? [y/N] ",
            told.listed(),
            step.shown()
        );
        let _ = out.flush();
    }
    if !said_yes(held) {
        return complain(&Failure::Said(String::from("nothing was sent")));
    }
    if let Some(stood) = &stood
        && let Err(moved) = stood.stands(git)
    {
        return complain(&Failure::Said(format!("nothing was sent: {moved}")));
    }
    match action::send(&step, git.environment(), Stdio::inherit()) {
        Ok(Some(0)) => ExitCode::SUCCESS,
        Ok(status) => complain(&ended_with(&step, status, "")),
        Err(error) => complain(&error.into()),
    }
}

/// The signals that end the program, held off while b4 has the terminal or rewrites the
/// branch: a break typed there is b4's, and the program ends with the signal's number once
/// b4 ended and what the command holds went with it. Once held they stay held: signal-hook
/// puts no default back, so `answer` is what ends the command.
struct Held {
    signals: Signals,
    /// The first that came, once one did.
    signal: Option<i32>,
}

impl Held {
    fn off() -> Result<Self, Failure> {
        Ok(Self {
            signals: Signals::new([SIGHUP, SIGINT, SIGQUIT, SIGTERM])?,
            signal: None,
        })
    }

    /// Whether one came since they were held off.
    fn came(&mut self) -> bool {
        if self.signal.is_none() {
            self.signal = self.signals.pending().next();
        }
        self.signal.is_some()
    }

    /// How the command ends: with `code`, or with the number of a signal that came, as the
    /// program would have ended by it.
    fn answer(mut self, code: ExitCode) -> ExitCode {
        let signal = self.signals.pending().next().or(self.signal);
        if let Some(signal) = signal {
            let _ = io::stdout().flush();
            std::process::exit(128 + signal);
        }
        code
    }
}

/// Whether a line saying `y` was typed on the terminal. The signals are held off while the
/// line is waited for, as b4 is about to have the terminal: one that comes ends the wait.
fn said_yes(held: &mut Held) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};

    let stdin = io::stdin();
    let mut typed = [PollFd::new(&stdin, PollFlags::IN)];
    let Ok(until) = Timespec::try_from(Duration::from_millis(100)) else {
        return false;
    };
    while !held.came() {
        if let Err(error) = poll(&mut typed, Some(&until)) {
            // Interrupted, the terminal is asked again; anything else ends the waiting.
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        if !typed[0].revents().contains(PollFlags::IN) {
            continue;
        }
        let mut answer = String::new();
        return io::stdin().read_line(&mut answer).is_ok() && answer.trim() == "y";
    }
    false
}

/// The series `branch` names in the repository around the current directory — the one
/// committed to last when none is — with what b4 says of it when b4 says.
fn series_at(branch: Option<&str>) -> Result<(Git, Series), Failure> {
    let git = Git::at(&std::env::current_dir()?)?;
    let workspace = local::find(&git)?;
    let mut series = the_series(&workspace, branch)?.clone();
    let _ = local::ask(&git, &mut series);
    Ok((git, series))
}

/// What the steps of the plan said, run one after another where nobody has to answer. A step
/// that ended with anything but 0 is the failure, in its last words, and nothing runs after
/// it.
pub(crate) fn ran(
    plan: &ActionPlan,
    env: &BTreeMap<OsString, OsString>,
) -> Result<String, Failure> {
    let said = action::carry_through(plan, env)?;
    Ok(said
        .iter()
        .map(words_of)
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// The step run where the person sees it, an editor: its terminal is where it says all it
/// has to, and nothing is taken down here. It ended with anything but 0 is the failure.
fn at_terminal(step: &ActionStep, env: &BTreeMap<OsString, OsString>) -> Result<String, Failure> {
    match action::in_person(step, env, Stdio::inherit())? {
        Some(0) => Ok(String::new()),
        status => Err(ended_with(step, status, "")),
    }
}

/// What a program said on its outputs, as it said it.
pub(crate) fn words_of(answer: &Said) -> String {
    format!("{}{}", answer.stderr(), answer.stdout())
        .trim()
        .to_string()
}

/// A step that ended with anything but 0, as the failure of the command.
pub(crate) fn ended_with(step: &ActionStep, status: Option<i32>, words: &str) -> Failure {
    let how = match status {
        Some(code) => format!("status {code}"),
        None => String::from("a signal"),
    };
    let words = if words.is_empty() {
        String::new()
    } else {
        format!(":\n{words}")
    };
    Failure::Said(format!(
        "`{}` in {} ended with {how}{words}",
        step.shown(),
        step.cwd.display()
    ))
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

/// The series on `branch`, or the one committed to last.
fn the_series<'a>(
    workspace: &'a local::Workspace,
    branch: Option<&str>,
) -> Result<&'a Series, Failure> {
    match branch {
        Some(branch) => workspace
            .series
            .iter()
            .find(|series| series.branch == branch)
            .ok_or_else(|| {
                Failure::Said(format!(
                    "no series b4 prep manages is on a branch named `{branch}`"
                ))
            }),
        None => workspace.series.first().ok_or_else(|| {
            Failure::Said(format!(
                "no series b4 prep manages in {}",
                workspace.root.display()
            ))
        }),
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
