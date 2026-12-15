//! Unit tests for the terminal interface modules.
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use loreroll_core::Error;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{LoadInfo, Revalidate, Stage};
use loreroll_core::model::{LoreLocator, MsgId, ThreadOrigin};
use loreroll_core::store::Store;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use signal_hook::consts::SIGTERM;

use super::app::{Action, App, Input, Mode, Phase, inbox};
use super::bench::{Bench, Read, review, series};
use super::keys::{Binding, Command, Ready, on_key};
use super::render;
use super::view::{Row, View};
use super::worker::{Job, Message, caught};
use super::{Outcome, draw};
use crate::{Failure, fixture};

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn pressed(code: KeyCode) -> KeyEvent {
    key(code, KeyModifiers::NONE)
}

/// A thread the archive holds.
fn lore() -> ThreadOrigin {
    ThreadOrigin::Lore(LoreLocator {
        base_url: String::from("https://lore.kernel.org"),
        inbox: String::from("all"),
        msgid: MsgId::new("cover@example.org"),
    })
}

/// The interface as a session starts it. What it gives the worker is kept for the test
/// to look at instead of being done.
fn started(mode: Mode) -> (App, Receiver<Job>) {
    let (worker, given) = mpsc::channel();
    (App::start(mode, Revalidate::WhenStale, worker), given)
}

/// The interface with the fixture's thread shown, as `open` leaves it once it came.
fn showing() -> (App, Receiver<Job>) {
    let (mut app, given) = started(Mode::Open { source: lore() });
    assert!(
        matches!(given.try_recv(), Ok(Job::Open { .. })),
        "the thread is asked for first"
    );
    app.first = false;
    app.done();
    let thread = fixture::thread();
    let view = View::new(&thread);
    app.phase = Phase::Showing { thread, view };
    (app, given)
}

/// The interface of the workbench once the repository's `series` were read, each with
/// the review of what it sent last.
fn workbench(series: Vec<Series>, store: Option<Arc<Store>>) -> (App, Receiver<Job>) {
    let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(
        PathBuf::from("/repo"),
        None,
        store,
    ))));
    assert!(
        matches!(given.try_recv(), Ok(Job::Survey { .. })),
        "the series are asked for first"
    );
    let reads = series
        .iter()
        .filter_map(|series| {
            let version = series.last_sent()?;
            Some(Read {
                branch: series.branch.clone(),
                tip: series.tip.clone(),
                version,
                result: Ok(review(&series.branch, version, None)),
            })
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(series, "/repo"),
        reads,
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    (app, given)
}

fn workspace(series: Vec<Series>, root: &str) -> local::Workspace {
    local::Workspace {
        root: PathBuf::from(root),
        current: None,
        series,
        unreadable: Vec::new(),
    }
}

fn selected(app: &App) -> Row {
    let Phase::Showing { view, .. } = &app.phase else {
        panic!("a thread is shown");
    };
    view.rows()[view.cursor()]
}

/// What the page says where a thread would be.
fn note(app: &App) -> &str {
    match &app.phase {
        Phase::Loading { note } | Phase::Idle { note } => note,
        Phase::Showing { .. } => panic!("a thread is shown"),
    }
}

#[test]
fn the_keys_walk_the_column() {
    let (mut app, _) = showing();
    assert_eq!(on_key(&mut app, pressed(KeyCode::Tab)), Action::None);
    assert_eq!(selected(&app), Row::Top(3), "Tab moves to the next patch");
    assert_eq!(on_key(&mut app, pressed(KeyCode::Tab)), Action::None);
    assert_eq!(selected(&app), Row::Top(4), "and round again to the first");
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('n'))), Action::None);
    assert_eq!(selected(&app), Row::Card(0));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('N'))), Action::None);
    assert_eq!(selected(&app), Row::Top(4));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('t'))), Action::None);
    let Phase::Showing { view, .. } = &app.phase else {
        panic!("a thread is shown");
    };
    assert!(!view.shows_top_comments());
}

#[test]
fn a_card_folds_and_the_commands_come_and_go() {
    let (mut app, _) = showing();
    on_key(&mut app, pressed(KeyCode::Char('n')));
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert!(app.shows_folded(0), "c closes the card under the mark");
    on_key(&mut app, pressed(KeyCode::Char('C')));
    assert!(
        [0, 1, 2, 4]
            .iter()
            .all(|comment| app.shows_folded(*comment)),
        "C closes every card in the column while one is open"
    );
    on_key(&mut app, pressed(KeyCode::Char('C')));
    assert!(
        [0, 1, 2, 4]
            .iter()
            .all(|comment| !app.shows_folded(*comment)),
        "and opens every card while all are closed"
    );
    on_key(&mut app, key(KeyCode::Char('?'), KeyModifiers::SHIFT));
    assert_eq!(app.input(), Input::Palette);
    assert_eq!(
        app.under(),
        Input::Page,
        "the page stays under the commands"
    );
    // j is one of their own keys, and moves the mark in them; q is not, and closes them
    // alone: it quits nothing while it does.
    on_key(&mut app, pressed(KeyCode::Char('j')));
    assert_eq!(app.palette.as_ref().map(|palette| palette.mark), Some(1));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::None);
    assert_eq!(
        app.input(),
        Input::Page,
        "a key that is not theirs only closes them"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::Quit);
}

#[test]
fn quitting_needs_no_thread_and_refreshing_needs_an_idle_page() {
    let (mut loading, given) = started(Mode::Open { source: lore() });
    assert!(
        matches!(given.try_recv(), Ok(Job::Open { .. })),
        "the thread is asked for first"
    );
    assert_eq!(
        on_key(&mut loading, pressed(KeyCode::Char('r'))),
        Action::None,
        "nothing can be refreshed while the first copy is still coming"
    );
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(on_key(&mut loading, pressed(KeyCode::Tab)), Action::None);
    assert_eq!(
        on_key(&mut loading, pressed(KeyCode::Char('q'))),
        Action::Quit
    );

    let (mut app, given) = showing();
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Open {
                revalidate: Revalidate::Always,
                ..
            })
        ),
        "the archive is asked about the thread again"
    );
    assert_eq!(app.busy().as_deref(), Some("checking the archive…"));
    assert_eq!(
        on_key(&mut app, pressed(KeyCode::Char('r'))),
        Action::None,
        "not while it is being asked"
    );
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(
        on_key(&mut app, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Action::Quit
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::Quit);
}

#[test]
fn a_thread_that_came_from_a_file_is_not_asked_of_the_archive() {
    let (mut app, given) = showing();
    app.mode = Mode::Open {
        source: ThreadOrigin::Stdin,
    };
    assert_eq!(
        on_key(&mut app, pressed(KeyCode::Char('r'))),
        Action::None,
        "there is nothing behind the thread to ask"
    );
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert!(
        !app.bindings().iter().any(|binding| binding.keys == "r"),
        "and the help says so"
    );

    let (app, _) = showing();
    assert!(
        app.bindings().iter().any(|binding| binding.keys == "r"),
        "a thread the archive holds is asked about again"
    );
    let (app, _) = workbench(vec![series("b4/probe", &[1])], None);
    assert!(
        app.bindings().iter().any(|binding| binding.keys == "x"),
        "and the workbench ticks"
    );
}

#[test]
fn a_key_with_alt_or_ctrl_does_nothing() {
    let (mut app, _) = showing();
    let before = selected(&app);
    for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
        on_key(&mut app, key(KeyCode::Char('j'), modifiers));
        on_key(&mut app, key(KeyCode::Tab, modifiers));
        on_key(&mut app, key(KeyCode::Char('q'), modifiers));
    }
    assert_eq!(selected(&app), before);
}

#[test]
fn the_inbox_shows_a_thread_keeps_an_older_one_and_ends_on_a_signal() {
    let (mut app, _) = started(Mode::Open { source: lore() });
    let (tx, rx) = mpsc::channel();
    tx.send(Message::Stage(Stage::Decoding))
        .expect("the stage arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        note(&app),
        "decoding…",
        "a stage is read while the thread is coming"
    );
    assert_eq!(app.busy().as_deref(), Some("decoding…"));

    tx.send(Message::Loaded(Box::new(Err(Error::EmptyThread))))
        .expect("the outcome arrives");
    assert!(
        matches!(inbox(&rx, &mut app), Err(Failure::Core(Error::EmptyThread))),
        "a thread that never comes is the end"
    );

    let (mut app, _) = showing();
    let before = selected(&app);
    tx.send(Message::Loaded(Box::new(Ok((
        fixture::thread(),
        LoadInfo::default(),
    )))))
    .expect("the outcome arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        selected(&app),
        before,
        "a thread brought in again leaves the page where it is"
    );
    assert!(app.notice.is_none() && !app.is_waiting());

    tx.send(Message::Loaded(Box::new(Err(Error::EmptyThread))))
        .expect("the failure arrives");
    assert!(
        matches!(inbox(&rx, &mut app), Ok(None)),
        "a refresh that fails is no end once something is shown"
    );
    assert!(app.notice.is_some(), "but it is said");

    tx.send(Message::Signal(SIGTERM))
        .expect("the signal arrives");
    assert!(matches!(
        inbox(&rx, &mut app),
        Ok(Some(Outcome::Signal(SIGTERM)))
    ));
}

#[test]
fn a_review_of_an_earlier_version_is_read_again_once_the_branch_moved_on() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[1, 2])], None);
    // The version before the last one is shown, its review placed on the branch as it
    // stood.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
    assert!(
        matches!(given.try_recv(), Ok(Job::Review { version: 1, .. })),
        "the review of the version before is asked for"
    );
    let (tx, rx) = mpsc::channel();
    tx.send(Message::Read(Box::new(Read {
        branch: String::from("b4/probe"),
        tip: String::from("tip"),
        version: 1,
        result: Ok(review("b4/probe", 1, None)),
    })))
    .expect("the review arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(app.sheet.review_of, Some(1));

    // The branch moved on, and the series were read again. What was placed on the branch
    // as it stood is not shown: the version shown is asked for again, for the branch as it
    // stands.
    let mut moved = series("b4/probe", &[1, 2, 3]);
    moved.tip = String::from("tip-2");
    let reads = vec![Read {
        branch: String::from("b4/probe"),
        tip: String::from("tip-2"),
        version: 3,
        result: Ok(review("b4/probe", 3, None)),
    }];
    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(vec![moved], "/repo"),
        reads,
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(note(&app), "reading the review of v1 of b4/probe…");
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Review { dir, series, version: 1, .. })
                if dir == Path::new("/repo") && series.tip == "tip-2"
        ),
        "the review is read again for the branch as it stands"
    );

    // What comes of the branch as it stood is not shown.
    tx.send(Message::Read(Box::new(Read {
        branch: String::from("b4/probe"),
        tip: String::from("tip"),
        version: 1,
        result: Ok(review("b4/probe", 1, None)),
    })))
    .expect("the review arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        note(&app),
        "reading the review of v1 of b4/probe…",
        "it is still to be read"
    );

    tx.send(Message::Read(Box::new(Read {
        branch: String::from("b4/probe"),
        tip: String::from("tip-2"),
        version: 1,
        result: Ok(review("b4/probe", 1, None)),
    })))
    .expect("the review arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(app.sheet.review_of, Some(1));
    assert!(!app.is_waiting());
}

#[test]
fn the_workbench_opens_on_the_version_sent_last_and_asks_for_the_ones_before_it() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[1, 2])], None);
    assert_eq!(
        (app.sheet.branch.as_deref(), app.sheet.review_of),
        (Some("b4/probe"), Some(2)),
        "the review of the version sent last is shown"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char(']'))), Action::None);
    assert_eq!(
        given.try_recv(),
        Err(TryRecvError::Empty),
        "nothing is after the last version"
    );

    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
    assert_eq!(note(&app), "reading the review of v1 of b4/probe…");
    assert!(
        matches!(given.try_recv(), Ok(Job::Review { dir, version: 1, .. }) if dir == Path::new("/repo")),
        "the review of the version before is asked for"
    );
    assert_eq!(
        app.busy().as_deref(),
        Some("reading the review of a version…")
    );

    let (tx, rx) = mpsc::channel();
    tx.send(Message::Read(Box::new(Read {
        branch: String::from("b4/probe"),
        tip: String::from("tip"),
        version: 1,
        result: Ok(review("b4/probe", 1, None)),
    })))
    .expect("the review arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        app.sheet.review_of,
        Some(1),
        "the review that came is shown"
    );
    assert!(!app.is_waiting());

    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('['))), Action::None);
    assert_eq!(
        app.sheet.review_of,
        Some(1),
        "nothing is before the first version"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char(']'))), Action::None);
    assert_eq!(app.sheet.review_of, Some(2));
    assert_eq!(
        given.try_recv(),
        Err(TryRecvError::Empty),
        "a review in memory is not asked for again"
    );
}

#[test]
fn the_series_shown_changes_one_at_a_time() {
    let (mut app, given) = workbench(
        vec![series("b4/probe", &[1]), series("b4/next", &[1, 2])],
        None,
    );
    assert_eq!(app.sheet.branch.as_deref(), Some("b4/probe"));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('h'))), Action::None);
    assert_eq!(
        app.sheet.branch.as_deref(),
        Some("b4/probe"),
        "nothing is before the first"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('l'))), Action::None);
    assert_eq!(
        (app.sheet.branch.as_deref(), app.sheet.review_of),
        (Some("b4/next"), Some(2))
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('L'))), Action::None);
    assert_eq!(
        app.sheet.branch.as_deref(),
        Some("b4/next"),
        "nothing is after the last"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('H'))), Action::None);
    assert_eq!(app.sheet.branch.as_deref(), Some("b4/probe"));
    assert_eq!(
        given.try_recv(),
        Err(TryRecvError::Empty),
        "both reviews were in memory"
    );
}

#[test]
fn a_series_that_sent_nothing_says_so_and_one_whose_review_was_not_read_says_why() {
    let (app, _) = workbench(vec![series("b4/probe", &[])], None);
    assert_eq!(
        note(&app),
        "b4/probe has not been sent yet: there is no review to place."
    );

    let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(
        PathBuf::from("/repo"),
        Some(String::from("b4/gone")),
        None,
    ))));
    assert!(
        matches!(given.try_recv(), Ok(Job::Survey { .. })),
        "the series are asked for first"
    );
    let (tx, rx) = mpsc::channel();
    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(Vec::new(), "/repo"),
        Vec::new(),
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(note(&app), "No series b4 prep manages in /repo");
    assert_eq!(
        app.remark.as_deref(),
        Some("no series b4 prep manages is on a branch named `b4/gone`")
    );

    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(vec![series("b4/probe", &[1])], "/repo"),
        vec![Read {
            branch: String::from("b4/probe"),
            tip: String::from("tip"),
            version: 1,
            result: Err(String::from("the archive could not be reached")),
        }],
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        note(&app),
        "The review of v1 of b4/probe could not be read:\nthe archive could not be reached"
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Survey { dir, revalidate: Revalidate::Always, .. }) if dir == Path::new("/repo")
        ),
        "asking again gives the worker the survey"
    );
    assert_eq!(
        app.busy().as_deref(),
        Some("asking b4 and the archive about the series…")
    );
}

#[test]
fn a_tick_through_the_workbench_is_kept_and_shown() {
    let state = tempfile::tempdir().expect("a place for the state");
    let store = Store::open(state.path()).expect("the state file opens");
    let (mut app, _) = workbench(vec![series("b4/probe", &[1])], Some(Arc::new(store)));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('n'))), Action::None);
    let comment = selected(&app).comment().expect("the mark is on a comment");
    let sample = review("b4/probe", 1, None);
    let comment_key = sample.thread.comments[comment].comment_key.clone();
    let msgid = sample.thread.comments[comment].msgid.clone();
    let key = series("b4/probe", &[1]).key().to_string();

    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
    assert_eq!(app.remark.as_deref(), Some("ticked"));
    assert!(app.sheet.ticked[comment]);
    let kept = Store::open(state.path()).expect("the state file opens");
    assert!(
        kept.ticked(&key, 1)
            .expect("the ticks are read")
            .contains(&comment_key, &msgid),
        "the tick is kept under the series"
    );

    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
    assert_eq!(app.remark.as_deref(), Some("unticked"));
    assert!(!app.sheet.ticked[comment]);
    let kept = Store::open(state.path()).expect("the state file opens");
    assert!(kept.ticked(&key, 1).expect("the ticks are read").is_empty());

    // What the last key did gives way to the next one.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('j'))), Action::None);
    assert_eq!(app.remark, None);

    // Without a state file nothing can be ticked, and the page is left as it was.
    let (mut app, _) = workbench(vec![series("b4/probe", &[1])], None);
    on_key(&mut app, pressed(KeyCode::Char('n')));
    let comment = selected(&app).comment().expect("the mark is on a comment");
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('x'))), Action::None);
    assert_eq!(
        app.remark.as_deref(),
        Some("the state file could not be opened, so a tick cannot be kept")
    );
    assert!(!app.sheet.ticked[comment]);
}

#[test]
fn the_first_failure_ends_the_workbench_and_a_later_one_is_a_remark() {
    let (mut app, _) = started(Mode::Bench(Box::new(Bench::new(
        PathBuf::from("/repo"),
        None,
        None,
    ))));
    let (tx, rx) = mpsc::channel();
    tx.send(Message::Surveyed(Box::new(Err(Error::EmptyThread))))
        .expect("the failure arrives");
    assert!(
        matches!(inbox(&rx, &mut app), Err(Failure::Core(Error::EmptyThread))),
        "a repository whose series cannot be read is the end"
    );

    let (mut app, _) = workbench(vec![series("b4/probe", &[1])], None);
    tx.send(Message::Surveyed(Box::new(Err(Error::EmptyThread))))
        .expect("the failure arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(
        app.notice.is_some() && !app.is_waiting(),
        "a refresh that failed is said, and nothing is waited for"
    );
    assert!(matches!(app.phase, Phase::Showing { .. }), "the page stays");
}

#[test]
fn a_panic_in_the_worker_is_a_failure_that_says_what_was_being_done() {
    let failure = caught("the review", || -> Result<(), Error> {
        panic!("it broke");
    })
    .expect_err("the panic is a failure");
    assert_eq!(failure.to_string(), "reading the review: it broke");
}

impl App {
    fn shows_folded(&self, comment: usize) -> bool {
        let Phase::Showing { view, .. } = &self.phase else {
            panic!("a thread is shown");
        };
        view.is_folded(comment)
    }
}

#[test]
fn every_mode_answers_its_own_keys_alone_and_names_them_in_its_action_bar() {
    // Every key a keyboard says that is a key here.
    let mut every: Vec<KeyCode> = ('a'..='z')
        .chain('A'..='Z')
        .chain('0'..='9')
        .chain("[]-=/',.;\\`+_<>:\"@#$%&*()!~|{}^".chars())
        .map(KeyCode::Char)
        .collect();
    every.extend([
        KeyCode::Char(' '),
        KeyCode::Char('?'),
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Esc,
        KeyCode::Enter,
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Up,
        KeyCode::Down,
    ]);
    let check = |app: &App, what: &str| {
        let bindings = app.keys();
        let mut answered = vec![0; bindings.len()];
        for key in &every {
            let of: Vec<usize> = bindings
                .iter()
                .enumerate()
                .filter(|(_, binding)| binding.answers(*key))
                .map(|(at, _)| at)
                .collect();
            assert!(of.len() <= 1, "{what}: {key:?} answers {:?}", of);
            if let [at] = of[..] {
                answered[at] += 1;
            }
        }
        assert!(
            answered.iter().all(|keys| *keys > 0),
            "{what}: a binding whose keys answer nothing: {answered:?}"
        );
        if app.palette.is_some() {
            assert_eq!(bar(app, 200), "j/k move · Enter do · Esc close", "{what}");
        } else {
            assert_eq!(
                app.input(),
                app.under(),
                "{what}: the commands are not shown over it"
            );
            let said = bar(app, 200);
            for binding in &bindings {
                if let Some(named) = binding.bar {
                    assert!(
                        said.contains(named),
                        "{what}: the action bar names {named}: {said}"
                    );
                }
            }
        }
    };

    let (app, _given) = showing();
    check(&app, "a thread on its own");
    let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    check(&app, "the workbench");
    on_key(&mut app, pressed(KeyCode::Char('?')));
    check(&app, "the commands shown");
}

#[test]
fn what_cannot_be_done_now_is_listed_after_what_can_with_why_and_is_not_done_from_there() {
    // The idle page has no comment under the mark to tick.
    let (mut app, given) = workbench(vec![series("b4/probe", &[])], None);
    while given.try_recv().is_ok() {
        app.done();
    }
    let named = |app: &App| {
        app.commands()
            .iter()
            .map(|command| (command.binding.keys, command.ready.clone()))
            .collect::<Vec<_>>()
    };
    let commands = named(&app);
    let first_refused = commands
        .iter()
        .position(|(_, ready)| matches!(ready, Ready::Not(_)))
        .expect("the comment under the mark cannot be ticked");
    assert!(
        commands[..first_refused]
            .iter()
            .all(|(_, ready)| !matches!(ready, Ready::Not(_)))
    );
    assert!(
        commands[first_refused..]
            .iter()
            .all(|(_, ready)| matches!(ready, Ready::Not(_))),
        "{commands:?}"
    );
    assert_eq!(commands[first_refused].0, "x");
    assert!(matches!(
        &commands[first_refused].1,
        Ready::Not(why) if !why.is_empty()
    ));

    // Walked to from the commands, it is not done: the worker is given nothing, and the commands
    // stay shown.
    on_key(&mut app, pressed(KeyCode::Char('?')));
    for _ in 0..first_refused {
        on_key(&mut app, pressed(KeyCode::Char('j')));
    }
    assert!(matches!(
        app.command_under_the_mark(),
        Some(Command {
            binding: Binding { keys: "x", .. },
            ..
        })
    ));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
    assert!(app.palette.is_some(), "the commands stay shown");
    assert!(
        matches!(given.try_recv(), Err(TryRecvError::Empty)),
        "the worker was given nothing"
    );
}

/// What was drawn on a terminal of `cols` by `rows`, line by line, trailing spaces cut.
fn drawn(app: &mut App, cols: u16, rows: u16) -> Vec<String> {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows))
        .expect("a terminal of the test's");
    terminal
        .draw(|frame| draw(frame, app))
        .expect("a drawing on it");
    let buffer = terminal.backend().buffer();
    (0..rows)
        .map(|row| {
            (0..cols)
                .map(|col| buffer[(col, row)].symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// What the action bar says for `app` on lines `width` cells wide: its lines, the spaces
/// around them cut, joined by newlines.
fn bar(app: &App, width: usize) -> String {
    let said: Vec<(&str, bool)> = app
        .keys()
        .iter()
        .filter_map(|binding| binding.bar.map(|said| (said, binding.keeps())))
        .collect();
    render::actions(width, &said, Style::new().add_modifier(Modifier::DIM))
        .iter()
        .map(|line| line.to_string().trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_action_bar_names_the_keys_of_what_answers_from_one_place() {
    let (app, _given) = showing();
    assert_eq!(bar(&app, 200), "? commands · q quit");
    let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    assert_eq!(bar(&app, 200), "? commands · q quit");
    on_key(&mut app, pressed(KeyCode::Char('?')));
    assert_eq!(bar(&app, 200), "j/k move · Enter do · Esc close");
}

#[test]
fn the_commands_shown_take_the_terminal_as_it_is_and_keep_the_one_under_the_mark_in_view() {
    let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    on_key(&mut app, pressed(KeyCode::Char('?')));
    assert_eq!(app.input(), Input::Palette);
    assert_eq!(bar(&app, 200), "j/k move · Enter do · Esc close");

    // Too many for a small terminal: the box is as tall as what is over the page and no
    // taller — the status line and the action bar stay under it —, and the last of the
    // commands is below what it holds.
    let small = drawn(&mut app, 60, 16);
    let bottom = small
        .iter()
        .position(|line| line.starts_with("└"))
        .expect("the box's bottom");
    assert_eq!(
        bottom, 13,
        "over the status line and the action bar:\n{small:#?}"
    );
    assert!(
        small[1].starts_with("┌") && small[1].contains(" commands "),
        "{small:#?}"
    );
    assert!(small[14].contains(" comments "), "{small:#?}");
    assert_eq!(
        small[15].trim(),
        "j/k move · Enter do · Esc close",
        "{small:#?}"
    );
    assert!(
        !small.join(" ").contains("wrap long lines"),
        "more commands than the terminal holds:\n{small:#?}"
    );

    // j walks the mark to the last of them, which is kept in view; k walks it back.
    for _ in 0..100 {
        on_key(&mut app, pressed(KeyCode::Char('j')));
    }
    let end = drawn(&mut app, 60, 16);
    let pointed = end
        .iter()
        .position(|line| line.contains("›"))
        .expect("one is pointed at");
    let bottom = end
        .iter()
        .position(|line| line.starts_with("└"))
        .expect("the box's bottom");
    assert!(pointed < bottom, "inside the box:\n{end:#?}");
    assert!(
        end[pointed].contains("wrap long lines"),
        "the last command is under the mark:\n{end:#?}"
    );
    let last = app.palette.as_ref().map(|palette| palette.mark);
    assert!(last.unwrap_or(0) > 1, "walked past the first ones");
    on_key(&mut app, pressed(KeyCode::Char('k')));
    assert_eq!(
        app.palette.as_ref().map(|palette| palette.mark),
        last.map(|mark| mark - 1)
    );

    // ? closes them and does nothing else; q closes them alone, and quits nothing.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('?'))), Action::None);
    assert!(
        app.palette.is_none(),
        "? closes them, and does nothing else"
    );
    on_key(&mut app, pressed(KeyCode::Char('?')));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::None);
    assert!(app.palette.is_none(), "q closes them alone");
    assert_eq!(
        on_key(&mut app, pressed(KeyCode::Char('q'))),
        Action::Quit,
        "with them gone it quits"
    );

    // Where the terminal holds them whole, the box is as tall as they are and no taller.
    let (mut app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    on_key(&mut app, pressed(KeyCode::Char('?')));
    let large = drawn(&mut app, 100, 30);
    let bottom = large
        .iter()
        .position(|line| line.trim_start().starts_with("└"))
        .expect("the box's bottom");
    assert!(
        bottom < 28,
        "shorter than the terminal, over its bars:\n{large:#?}"
    );
}
