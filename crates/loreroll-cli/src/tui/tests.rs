//! Unit tests for the terminal interface modules.
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

use loreroll_core::Error;
use loreroll_core::b4::Collected;
use loreroll_core::checks::Checks;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{LoadInfo, Revalidate, Stage};
use loreroll_core::model::{ActionPlan, ActionStep, LoreLocator, MsgId, Risk, ThreadOrigin};
use loreroll_core::review::Mailbox;
use loreroll_core::send::{self, Outgoing, Sign};
use loreroll_core::store::Store;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use signal_hook::consts::SIGTERM;

use super::app::{Action, After, App, BUSY, Before, Input, Mode, Phase, inbox};
use super::bench::{Bench, Read, review, series};
use super::flight::{Flight, Tab, Whole, Written};
use super::keys::{Binding, Command, Ready, on_key};
use super::render;
use super::trailers::Offer;
use super::view::{Row, View};
use super::worker::{
    Asked, Carried, Checked, Job, Leaving, Letter, Message, Posted, Wrote, caught, unadded,
};
use super::{Outcome, draw, state};
use crate::{Failure, fixture};

/// The two ends of what the worker says to the workbench.
type Said = (Sender<Message>, Receiver<Message>);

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
    let posted = Arc::new(Mutex::new(Posted::default()));
    (
        App::start(mode, Revalidate::WhenStale, worker, posted),
        given,
    )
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

/// What b4 runs to add the trailers it listed, as the box offers it.
fn adding() -> ActionPlan {
    ActionPlan {
        title: String::from("add the trailers the review of b4/probe collected"),
        steps: vec![ActionStep {
            argv: [
                "b4",
                "-n",
                "--offline-mode",
                "--no-stdin",
                "trailers",
                "-u",
                "--use-local-mbox",
                "/kept/thread.mbox",
                "b4/probe-v1@example.org",
            ]
            .map(String::from)
            .to_vec(),
            stdin: None,
            cwd: PathBuf::from("/repo"),
            env: std::collections::BTreeMap::new(),
            risk: Risk::LocalMutate,
            summary: String::from("adds them"),
        }],
    }
}

/// b4's answer about the trailers of the series on `branch`, as the worker brings it in.
fn answered(result: Result<Collected, String>) -> Message {
    Message::Trailers(Box::new(Asked {
        branch: String::from("b4/probe"),
        version: 1,
        result,
    }))
}

/// What the status line says, and nothing where it says nothing.
fn said(app: &App) -> String {
    state(app)
        .first()
        .map_or_else(String::new, ToString::to_string)
}

#[test]
fn the_room_of_the_mailbox_is_taken_back_when_the_offer_is_over_or_the_session_ends() {
    let room_of = |given: &Receiver<Job>| match given.try_recv() {
        Ok(Job::Trailers { room, .. }) => room,
        other => panic!("b4 is asked about the trailers: {other:?}"),
    };
    let room_stands = |room: &Mailbox| room.path().parent().is_some_and(std::path::Path::exists);
    let asked = || {
        let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
        on_key(&mut app, pressed(KeyCode::Char('T')));
        let room = room_of(&given);
        (app, given, room)
    };

    // The box closes while b4 is still being asked: the job keeps the room, and the
    // room is taken away all the same.
    let (mut app, _given, room) = asked();
    assert!(room_stands(&room), "the room is made before b4 is asked");
    on_key(&mut app, pressed(KeyCode::Char('q')));
    assert!(!room_stands(&room), "the room goes with the box");

    // The session ends with the box still up.
    let (app, _given, room) = asked();
    drop(Leaving(Arc::clone(&app.posted)));
    assert!(!room_stands(&room), "the room goes with the session");

    // The box closes while b4 adds: b4 reads the mail, and the room stays until it is done.
    let (mut app, given, room) = asked();
    let (tx, rx) = mpsc::channel();
    tx.send(answered(Ok(Collected::WouldAdd {
        listed: String::from("+ Reviewed-by: Rev <rev@example.org>"),
        apply: adding(),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    on_key(&mut app, pressed(KeyCode::Char('y')));
    assert!(
        matches!(given.try_recv(), Ok(Job::Trailers { apply: true, .. })),
        "b4 is let to add them"
    );
    on_key(&mut app, pressed(KeyCode::Char('q')));
    assert!(room_stands(&room), "the room stays while b4 adds");
    tx.send(answered(Ok(Collected::Done(String::from(
        "Trailers updated.",
    )))))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(!room_stands(&room), "the room goes once b4 is done");
}

#[test]
fn why_b4_added_nothing_is_the_last_the_worker_said_of_it_whatever_was_said_on_the_way() {
    let (tx, rx) = mpsc::channel();
    for message in [
        Message::Signal(signal_hook::consts::SIGINT),
        answered(Err(String::from("b4 refused"))),
        Message::Signal(signal_hook::consts::SIGTERM),
    ] {
        tx.send(message).expect("it is said on the way");
    }
    assert_eq!(unadded(&rx).as_deref(), Some("b4 refused"));

    // A refusal told of before is not b4's last word.
    let (tx, rx) = mpsc::channel();
    for message in [
        answered(Err(String::from("b4 refused"))),
        answered(Ok(Collected::Done(String::from("Trailers updated.")))),
    ] {
        tx.send(message).expect("it is said on the way");
    }
    assert_eq!(unadded(&rx), None);
}

#[test]
fn the_trailers_are_asked_of_b4_and_added_from_the_box_over_the_page() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
    let (tx, rx) = mpsc::channel();

    on_key(&mut app, pressed(KeyCode::Char('T')));
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Trailers {
                apply: false,
                version: 1,
                ..
            })
        ),
        "b4 is asked which trailers it would add"
    );
    let offer = app.offer.as_ref().expect("the box is over the page");
    assert_eq!(
        (offer.branch.as_str(), offer.version, offer.said.as_str()),
        ("b4/probe", 1, "asking b4…")
    );
    assert_eq!(said(&app), "asking b4 about the trailers…");
    // b4 is asked one thing at a time.
    app.offer = None;
    on_key(&mut app, pressed(KeyCode::Char('T')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert!(
        app.remark
            .as_deref()
            .is_some_and(|remark| remark.starts_with("b4 is being asked something else")),
        "and the page says why nothing happened"
    );

    // b4 lists what it would add: the box says so, with the command that adds them.
    let listed =
        String::from("probe: check the return value\n  + Reviewed-by: Rev <rev@example.org>");
    tx.send(answered(Ok(Collected::WouldAdd {
        listed: listed.clone(),
        apply: adding(),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(!app.is_waiting());
    let offer = app.offer.as_ref().expect("the box stays over the page");
    assert!(offer.said.contains("+ Reviewed-by: Rev <rev@example.org>"));
    assert!(
            offer.text().contains(
                "y adds them to the patches, running in /repo:\nb4 -n --offline-mode --no-stdin trailers -u --use-local-mbox /kept/thread.mbox b4/probe-v1@example.org"
            ),
            "{}",
            offer.text()
        );
    assert_eq!(
        bar(&app, 200),
        "y add · j/k scroll · ? commands · Esc close"
    );

    // The box takes the keys the page under it would answer to.
    on_key(&mut app, pressed(KeyCode::Char('j')));
    assert_eq!(
        app.offer.as_ref().map(|offer| offer.top),
        Some(1),
        "j scrolls the box"
    );
    on_key(&mut app, pressed(KeyCode::Char('k')));
    assert_eq!(app.offer.as_ref().map(|offer| offer.top), Some(0));
    assert_eq!(
        on_key(&mut app, pressed(KeyCode::Char('q'))),
        Action::None,
        "q closes the box, not the workbench"
    );
    assert!(app.offer.is_none());

    // `y` lets b4 add them, once.
    on_key(&mut app, pressed(KeyCode::Char('T')));
    assert!(matches!(
        given.try_recv(),
        Ok(Job::Trailers { apply: false, .. })
    ));
    tx.send(answered(Ok(Collected::WouldAdd {
        listed,
        apply: adding(),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    on_key(&mut app, pressed(KeyCode::Char('y')));
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Trailers {
                apply: true,
                version: 1,
                ..
            })
        ),
        "b4 is let to add them"
    );
    assert_eq!(
        app.offer
            .as_ref()
            .map(|offer| (offer.apply.is_none(), offer.said.as_str())),
        Some((true, "adding the trailers…"))
    );
    assert_eq!(said(&app), "adding the trailers…");
    on_key(&mut app, pressed(KeyCode::Char('y')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty), "offered once");

    // b4 says it added them: the box says so, and the series are read again.
    tx.send(answered(Ok(Collected::Done(String::from(
        "Trailers updated.",
    )))))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        app.offer.as_ref().map(|offer| offer.said.as_str()),
        Some("Trailers updated.")
    );
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::Survey {
                revalidate: Revalidate::WhenStale,
                ..
            })
        ),
        "what the branch says is read again, without asking the archive about a fresh copy"
    );
    assert_eq!(said(&app), "asking b4 and the archive about the series…");
    app.done();
    assert_eq!(bar(&app, 200), "j/k scroll · ? commands · Esc close");

    // Why b4 refused is said in the box, and nothing is offered.
    app.offer = None;
    on_key(&mut app, pressed(KeyCode::Char('T')));
    assert!(matches!(
        given.try_recv(),
        Ok(Job::Trailers { apply: false, .. })
    ));
    tx.send(answered(Err(String::from(
        "b4/probe: is checked out in no work tree, and `b4` works on a branch where it is \
             checked out",
    ))))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    let offer = app.offer.as_ref().expect("the box says why");
    assert!(
        offer
            .said
            .starts_with("b4/probe: is checked out in no work tree")
    );
    assert!(offer.apply.is_none());
    on_key(&mut app, pressed(KeyCode::Char('y')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Esc)), Action::None);
    assert!(app.offer.is_none());
    assert_eq!(
        on_key(&mut app, pressed(KeyCode::Char('q'))),
        Action::Quit,
        "with the box gone, q quits again"
    );
}

#[test]
fn a_series_that_sent_nothing_is_not_asked_of_b4_for_trailers() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[])], None);
    on_key(&mut app, pressed(KeyCode::Char('T')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert!(app.offer.is_none());
    assert_eq!(
        app.remark.as_deref(),
        Some("b4/probe has not been sent yet: there is no review to collect trailers from")
    );
}

/// b4's answer about the patches of the series on `b4/probe`, as the worker brings it in.
fn checked(result: Result<Checks, String>) -> Message {
    Message::Checked(Box::new(Checked {
        branch: String::from("b4/probe"),
        result,
    }))
}

/// b4's answer about the cover letter of the series on `b4/probe`, as the worker brings
/// it in.
fn carried(did: Letter, result: Result<&str, &str>) -> Message {
    Message::Carried(Box::new(Carried {
        branch: String::from("b4/probe"),
        did,
        result: result.map(str::to_string).map_err(str::to_string),
    }))
}

/// An empty repository of the test's own, where git finds none of the person's own
/// configuration.
fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a repository");
    let output = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    dir
}

/// What git says of `args` in the repository of the test's own, as the test's own person.
fn said_in(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Probe",
            "-c",
            "user.email=probe@example.org",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("text")
}

/// The workbench's series, checked out in `root`, its tip a commit the repository there
/// holds on its branch.
fn checked_out(root: &Path) -> Series {
    said_in(
        root,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "probe: add a variable",
        ],
    );
    said_in(root, &["branch", "-q", "-M", "b4/probe"]);
    let mut held = series("b4/probe", &[1]);
    held.tip = said_in(root, &["rev-parse", "HEAD"]).trim_end().to_string();
    held.worktree = Some(root.to_path_buf());
    held
}

/// The workbench on the series, checked out in a repository of the test's own, with
/// nothing asked of the worker.
fn at(root: PathBuf, series: Series) -> (App, Receiver<Job>) {
    let (mut app, given) = started(Mode::Bench(Box::new(Bench::new(root.clone(), None, None))));
    assert!(
        matches!(given.try_recv(), Ok(Job::Survey { .. })),
        "the series are asked for first"
    );
    let Mode::Bench(bench) = &mut app.mode else {
        panic!("the workbench");
    };
    bench
        .adopt(workspace(vec![series], &root.to_string_lossy()))
        .expect("the series is the one asked for");
    app.first = false;
    app.enter();
    assert!(
        matches!(given.try_recv(), Ok(Job::Review { .. })),
        "the review of what it sent is asked for"
    );
    // The survey of before and the review with it: both answered.
    app.done();
    app.done();
    (app, given)
}

/// What the panel over the page says of what was last done.
fn remark(app: &App) -> Option<String> {
    app.flight.as_ref().and_then(|flight| flight.remark.clone())
}

/// Which command of the tab was copied through the terminal last.
fn copied(app: &App) -> Option<bool> {
    app.flight.as_ref().and_then(|flight| flight.copied)
}

#[test]
fn the_panel_before_sending_opens_on_what_the_checker_said_and_the_page_under_it_stays() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
    let (tx, rx) = mpsc::channel();
    let line = |app: &App| {
        app.flight
            .as_ref()
            .and_then(|flight| flight.finding())
            .map(|(patch, finding)| (patch, finding.line))
    };

    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('p'))), Action::None);
    assert!(
        matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == Path::new("/repo")),
        "b4 is asked first what the checker said of the patches"
    );
    let panel = app.flight.as_ref().expect("the panel is over the page");
    assert_eq!(
        (panel.branch.as_str(), panel.tab()),
        ("b4/probe", Tab::Checks)
    );
    assert!(
        app.bindings().iter().any(|binding| binding.keys == "Tab"),
        "the help tells of the panel's keys"
    );
    assert!(
        !app.bindings().iter().any(|binding| binding.keys == "x"),
        "and of nothing under it"
    );

    // The page under it answers to nothing, and b4 is asked one thing at a time.
    on_key(&mut app, pressed(KeyCode::Char('x')));
    on_key(&mut app, pressed(KeyCode::Char('r')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert!(app.sheet.ticked.iter().all(|ticked| !*ticked));
    assert!(app.remark.is_none(), "what is said is said in the panel");
    assert_eq!(remark(&app).as_deref(), Some(BUSY));
    assert_eq!(said(&app), "checking the patches with b4…");

    // b4 could not: its words are the panel's.
    tx.send(checked(Err(String::from(
        "This branch has uncommitted changes, sorry.\n",
    ))))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        remark(&app),
        None,
        "what was said of asking b4 went with its answer"
    );

    // Asked again once b4 answered: it says what the checker said, and the mark walks it.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('r'))), Action::None);
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    assert_eq!(line(&app), None, "b4 is asked again meanwhile");
    tx.send(checked(Ok(Checks::read(
            "1a2b3c4d5e6f: probe: add a variable\n  check: a.c:3: ERROR: do not use C99 // comments\n  check: a.c:5: WARNING: a blank line is due\n",
        ))))
        .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(line(&app), Some((0, Some(3))));
    on_key(&mut app, pressed(KeyCode::Char('j')));
    assert_eq!(line(&app), Some((0, Some(5))));

    // The tabs walk round; what would go out is written out as its tab is entered, once.
    on_key(&mut app, pressed(KeyCode::Tab));
    assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Cover));
    on_key(&mut app, pressed(KeyCode::Tab));
    assert!(
        matches!(given.try_recv(), Ok(Job::WriteOut { dir, sign: Sign::AsConfigured, .. }) if dir == Path::new("/repo")),
        "the messages are written out as the tab is entered"
    );
    on_key(&mut app, pressed(KeyCode::BackTab));
    on_key(&mut app, pressed(KeyCode::BackTab));
    assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Checks));
    on_key(&mut app, pressed(KeyCode::BackTab));
    assert_eq!(
        app.flight.as_ref().map(Flight::tab),
        Some(Tab::Send),
        "a walk round"
    );
    assert_eq!(
        given.try_recv(),
        Err(TryRecvError::Empty),
        "b4 is writing already"
    );

    // The panel goes with p, with q and with Esc; then q quits again.
    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(app.flight.is_none());
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('q'))), Action::Quit);
}

#[test]
fn the_cover_letter_is_collected_into_by_b4_and_taken_as_marked_once_b4_is_free() {
    let (mut app, given) = workbench(vec![series("b4/probe", &[1])], None);
    let (tx, rx) = mpsc::channel();
    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    on_key(&mut app, pressed(KeyCode::Tab));
    assert_eq!(app.flight.as_ref().map(Flight::tab), Some(Tab::Cover));

    // b4 is asked one thing at a time: while it checks, the letter waits.
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(remark(&app).as_deref(), Some(BUSY));
    tx.send(checked(Ok(Checks::default())))
        .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));

    // Nothing to write while every recipient is kept.
    on_key(&mut app, pressed(KeyCode::Enter));
    assert_eq!(
        remark(&app).as_deref(),
        Some("every recipient is kept: the letter is as it goes out.")
    );

    // b4 collects into the letter, rewriting it: what it says stays, and the series is
    // read again.
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert!(
        matches!(given.try_recv(), Ok(Job::Cover { did: Letter::Collect, dir, .. }) if dir == Path::new("/repo"))
    );
    assert!(
        app.waits_for_b4(),
        "b4 rewrites the commits: it is not to be cut short"
    );
    on_key(&mut app, pressed(KeyCode::Enter));
    assert_eq!(
        given.try_recv(),
        Err(TryRecvError::Empty),
        "one thing at a time"
    );
    assert_eq!(remark(&app).as_deref(), Some(BUSY));
    tx.send(carried(
        Letter::Collect,
        Ok("+ To: Series List <series@example.org>"),
    ))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(!app.waits_for_b4());
    assert!(
        matches!(given.try_recv(), Ok(Job::Survey { .. })),
        "what the branch says is read again"
    );

    // The letter as b4 left it is what the tab shows.
    let mut lettered = series("b4/probe", &[1]);
    lettered.cover.lines.extend([
        String::new(),
        String::from("To: Alice <alice@example.org>"),
        String::from("Cc: Series List <series@example.org>"),
    ]);
    let reads = vec![Read {
        branch: String::from("b4/probe"),
        tip: lettered.tip.clone(),
        version: 1,
        result: Ok(review("b4/probe", 1, None)),
    }];
    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(vec![lettered], "/repo"),
        reads,
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(
        app.flight.as_ref().map(Flight::kept),
        Some([true, true].as_slice())
    );

    // Dropped by the mark, the letter is taken as marked.
    on_key(&mut app, pressed(KeyCode::Char(' ')));
    assert_eq!(
        app.flight.as_ref().map(Flight::kept),
        Some([false, true].as_slice())
    );
    on_key(&mut app, pressed(KeyCode::Enter));
    assert!(
        matches!(given.try_recv(), Ok(Job::Cover { did: Letter::Write, kept, dir, .. }) if kept == [false, true] && dir == Path::new("/repo"))
    );
    tx.send(carried(Letter::Write, Ok("Cover letter updated.")))
        .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(matches!(given.try_recv(), Ok(Job::Survey { .. })));
    assert_eq!(
        remark(&app).as_deref(),
        Some("the cover letter is written as marked. b4 said:\nCover letter updated.")
    );

    // b4 refusing is its own words in the panel, and nothing is read again.
    app.done();
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert!(matches!(
        given.try_recv(),
        Ok(Job::Cover {
            did: Letter::Collect,
            ..
        })
    ),);
    let refused = "`b4 prep --auto-to-cc` in /repo: exited with status 1: CRITICAL: no";
    tx.send(carried(Letter::Collect, Err(refused)))
        .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert_eq!(given.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(remark(&app).as_deref(), Some(refused));
    assert!(!app.waits_for_b4());

    // The panel goes with the series.
    tx.send(Message::Surveyed(Box::new(Ok((
        workspace(Vec::new(), "/repo"),
        Vec::new(),
    )))))
    .expect("the series arrive");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(app.flight.is_none(), "the panel goes with the series");
}

#[test]
fn nothing_is_sent_by_any_key_and_the_commands_that_would_send_it_are_copied_by_hand() {
    let repo = repository();
    let root = repo.path().to_path_buf();
    let series = checked_out(&root);
    let (mut app, given) = at(root.clone(), series);
    let (tx, rx) = mpsc::channel();

    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == root));
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Tab));
    assert!(matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root));

    // While b4 is asked of, nothing more is asked of it, and nothing is copied.
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert_eq!(remark(&app).as_deref(), Some(BUSY));

    // b4 would not sign: what was written out is nothing, and S has b4 not sign.
    tx.send(checked(Ok(Checks::default())))
        .expect("the answer arrives");
    tx.send(Message::Wrote(Box::new(Wrote {
        branch: String::from("b4/probe"),
        answer: Err(String::from(
            "`b4 send -o …` in /repo: exited with status 1: CRITICAL: Error signing",
        )),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    on_key(&mut app, pressed(KeyCode::Char('c')));
    assert!(
        remark(&app)
            .as_deref()
            .is_some_and(|why| why.starts_with("b4 has not written the messages out"))
    );
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('S'))), Action::None);
    assert!(
        matches!(
            given.try_recv(),
            Ok(Job::WriteOut {
                sign: Sign::Not,
                ..
            })
        ),
        "written out again, unsigned"
    );
    let message = Whole {
        of: Outgoing {
            name: String::from("0001-probe-add-a-variable.eml"),
            subject: String::from("[PATCH] probe: add a variable"),
            to: vec![String::from("List <list@example.org>")],
            cc: Vec::new(),
        },
        text: String::from("From: Probe <probe@example.org>\n\nnothing"),
    };
    tx.send(Message::Wrote(Box::new(Wrote {
        branch: String::from("b4/probe"),
        answer: Ok(Written {
            messages: vec![message],
            commands: send::Commands {
                cwd: root.clone(),
                to_myself: String::from("b4 send --reflect --no-sign"),
                to_everyone: String::from("b4 send --no-sign"),
            },
        }),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));

    // The commands are copied through the terminal, and the tab says which by its line.
    // No key runs one: what was asked of the worker is all that was asked.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('c'))), Action::None);
    assert_eq!(copied(&app), Some(false));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('C'))), Action::None);
    assert_eq!(copied(&app), Some(true));
    for key in ['s', 'y'] {
        assert_eq!(on_key(&mut app, pressed(KeyCode::Char(key))), Action::None);
    }
    assert_eq!(app.under(), Input::Panel { tab: Tab::Send });
    assert!(app.after.is_none(), "nothing ran before the person");
    assert!(
        matches!(given.try_recv(), Err(TryRecvError::Empty)),
        "b4 is asked nothing more"
    );
}

#[test]
fn while_b4_writes_the_messages_out_the_session_waits_for_it() {
    let repo = repository();
    let root = repo.path().to_path_buf();
    let series = checked_out(&root);
    let (mut app, given) = at(root.clone(), series);
    let (tx, rx) = mpsc::channel();
    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Tab));
    assert!(matches!(given.try_recv(), Ok(Job::WriteOut { .. })));

    // b4 answers of the patches while the messages are still to be written: that job is
    // out still, and the session waits for it.
    tx.send(checked(Ok(Checks::default())))
        .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(app.waits_for_b4(), "b4 is still writing the messages out");
    assert!(
        app.busy()
            .is_some_and(|what| what.starts_with("having b4 write the messages out")),
        "{}",
        app.busy().unwrap_or_default()
    );

    tx.send(Message::Wrote(Box::new(Wrote {
        branch: String::from("b4/probe"),
        answer: Ok(Written {
            messages: Vec::new(),
            commands: send::Commands {
                cwd: root.clone(),
                to_myself: String::from("b4 send --reflect"),
                to_everyone: String::from("b4 send"),
            },
        }),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    assert!(!app.waits_for_b4(), "b4 is done writing");
    assert!(app.busy().is_none());
    assert!(
        app.flight.as_ref().is_some_and(Flight::is_written_out),
        "what it wrote is looked over"
    );
}

#[test]
fn a_finding_that_cannot_be_stopped_at_changes_nothing_and_says_why() {
    let repo = repository();
    let root = repo.path().to_path_buf();
    let (mut app, given) = at(root.clone(), checked_out(&root));
    let (tx, rx) = mpsc::channel();
    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    tx.send(checked(Ok(Checks::read(
        "1a2b3c4d5e6f: probe: add a variable\n  check: a.c:3: ERROR: do not use C99 // comments\n",
    ))))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));

    assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
    assert_eq!(
        remark(&app).as_deref(),
        Some("b4/probe: has no patch number 0")
    );
    assert!(app.after.is_none());

    // b4 is asked of: the patch waits.
    on_key(&mut app, pressed(KeyCode::Char('r')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
    assert_eq!(remark(&app).as_deref(), Some(BUSY));
}

#[test]
fn the_cover_letter_is_opened_in_the_editor_before_the_person_and_the_series_read_after() {
    let repo = repository();
    let root = repo.path().to_path_buf();
    let (mut app, given) = at(root.clone(), checked_out(&root));
    on_key(&mut app, pressed(KeyCode::Char('p')));
    assert!(matches!(given.try_recv(), Ok(Job::Check { .. })));
    on_key(&mut app, pressed(KeyCode::Tab));

    // b4 is asked of: the editor waits.
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('e'))), Action::None);
    assert_eq!(remark(&app).as_deref(), Some(BUSY));
    app.done();
    let Action::Before(before) = on_key(&mut app, pressed(KeyCode::Char('e'))) else {
        panic!("the editor opens")
    };
    assert_eq!(before.step.argv, ["b4", "prep", "--edit-cover"]);
    assert_eq!(before.step.cwd, root);
    assert_eq!(
        before.step.env.get("GIT_CONFIG_KEY_0").map(String::as_str),
        Some("core.editor")
    );

    // However the editor ended, what the letter is now is read again.
    let again = Before {
        env: before.env.clone(),
        ..before.clone()
    };
    app.came_back(before, Ok(Some(1)));
    assert!(matches!(given.try_recv(), Ok(Job::Survey { .. })));
    assert!(app.after.is_none());
    assert!(
        remark(&app)
            .as_deref()
            .is_some_and(|why| why.ends_with("ended with status 1"))
    );

    app.done();
    app.after = Some(After::Letter);
    app.came_back(again, Ok(Some(0)));
    assert_eq!(
        remark(&app).as_deref(),
        Some("the cover letter is as the editor left it.")
    );
}

/// What b4 wrote out for the series in `root`: the messages, by name and subject, each to
/// the list, with the commands that would send them.
fn written(root: &Path, messages: impl IntoIterator<Item = (String, String)>) -> Written {
    Written {
        messages: messages
            .into_iter()
            .map(|(name, subject)| Whole {
                of: Outgoing {
                    name,
                    subject,
                    to: vec![String::from("List <list@example.org>")],
                    cc: Vec::new(),
                },
                text: format!(
                    "From: Probe <probe@example.org>\n\n{}",
                    (0..40).map(|n| format!("line {n}\n")).collect::<String>()
                ),
            })
            .collect(),
        commands: send::Commands {
            cwd: root.to_path_buf(),
            to_myself: String::from("b4 send --reflect"),
            to_everyone: String::from("b4 send"),
        },
    }
}

/// The workbench with what would go out written out — three messages — and the panel on
/// that tab, b4 idle. What comes back is the repository, the workbench, where its jobs
/// go, and the two ends of what the worker says to it.
fn written_out() -> (tempfile::TempDir, App, Receiver<Job>, Said) {
    let repo = repository();
    let root = repo.path().to_path_buf();
    let series = checked_out(&root);
    let (mut app, given) = at(root.clone(), series);
    let (tx, rx) = mpsc::channel();
    on_key(&mut app, pressed(KeyCode::Char('p')));
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Tab));
    assert!(matches!(given.try_recv(), Ok(Job::Check { dir, .. }) if dir == root));
    assert!(matches!(given.try_recv(), Ok(Job::WriteOut { dir, .. }) if dir == root));
    tx.send(checked(Ok(Checks::default())))
        .expect("the answer arrives");
    tx.send(Message::Wrote(Box::new(Wrote {
        branch: String::from("b4/probe"),
        answer: Ok(written(
            &root,
            (1..=3).map(|at| (format!("{at:04}-probe.eml"), format!("probe: patch {at}"))),
        )),
    })))
    .expect("the answer arrives");
    assert!(matches!(inbox(&rx, &mut app), Ok(None)));
    (repo, app, given, (tx, rx))
}

#[test]
fn a_message_shown_as_b4_wrote_it_scrolls_with_j_and_k_and_answers_nothing_else() {
    let (_repo, mut app, given, _said) = written_out();
    assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
    assert_eq!(app.under(), Input::Message);
    assert_eq!(
        bar(&app, 200),
        "j/k scroll · Enter back · ? commands · Esc close"
    );
    let top = |app: &App| app.flight.as_ref().map_or(u16::MAX, Flight::scrolled);
    assert_eq!(top(&app), 0);
    for key in [KeyCode::Char('j'), KeyCode::Down] {
        on_key(&mut app, pressed(key));
    }
    assert_eq!(top(&app), 2, "j scrolls, as the action bar says");
    for key in [KeyCode::Char('k'), KeyCode::Up] {
        on_key(&mut app, pressed(key));
    }
    assert_eq!(top(&app), 0);
    on_key(&mut app, pressed(KeyCode::Char('J')));
    assert_eq!(top(&app), 1, "J scrolls here as on the tabs");

    // The keys of the tab under it answer to nothing while the message is shown.
    for key in ['c', 'C', 's', 'S', 'r', 'x', 'l', ' '] {
        on_key(&mut app, pressed(KeyCode::Char(key)));
    }
    assert_eq!(app.under(), Input::Message);
    assert!(
        matches!(given.try_recv(), Err(TryRecvError::Empty)),
        "b4 was asked nothing"
    );
    assert_eq!(copied(&app), None, "and nothing of it was copied");

    // Enter leaves the message for the list, which answers to its own keys again.
    on_key(&mut app, pressed(KeyCode::Enter));
    assert_eq!(app.under(), Input::Panel { tab: Tab::Send });
    assert_eq!(on_key(&mut app, pressed(KeyCode::Char('c'))), Action::None);
    assert_eq!(
        copied(&app),
        Some(false),
        "the tab answers to its own keys again"
    );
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
    let (app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    check(&app, "the workbench");
    let (_repo, mut app, _given, _said) = written_out();
    check(&app, "what would go out");
    on_key(&mut app, pressed(KeyCode::BackTab));
    check(&app, "the cover letter");
    on_key(&mut app, pressed(KeyCode::BackTab));
    check(&app, "the checker's findings");
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Enter));
    check(&app, "a message as b4 wrote it");
    on_key(&mut app, pressed(KeyCode::Enter));
    on_key(&mut app, pressed(KeyCode::Char('?')));
    check(&app, "the commands shown");
    on_key(&mut app, pressed(KeyCode::Esc));
    app.offer = Some(Offer {
        branch: String::from("b4/probe"),
        version: 1,
        said: String::from("nothing to add"),
        apply: None,
        top: 0,
    });
    check(&app, "the trailers");
    app.offer.as_mut().expect("the box of the trailers").apply = Some(adding());
    check(&app, "the trailers to add");
}

#[test]
fn what_cannot_be_done_now_is_listed_after_what_can_with_why_and_is_not_done_from_there() {
    // A series sent nowhere: the trailers of its review cannot be asked for.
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
        .expect("something cannot be done on a series sent nowhere");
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
    assert_eq!(commands[first_refused].0, "T");
    assert!(matches!(
        &commands[first_refused].1,
        Ready::Not(why) if !why.is_empty()
    ));

    // Walked to from the commands, it is not done: b4 is asked nothing, and the commands
    // stay shown.
    on_key(&mut app, pressed(KeyCode::Char('?')));
    for _ in 0..first_refused {
        on_key(&mut app, pressed(KeyCode::Char('j')));
    }
    assert!(matches!(
        app.command_under_the_mark(),
        Some(Command {
            binding: Binding { keys: "T", .. },
            ..
        })
    ));
    assert_eq!(on_key(&mut app, pressed(KeyCode::Enter)), Action::None);
    assert!(app.palette.is_some(), "the commands stay shown");
    assert!(app.offer.is_none(), "no trailers are asked for");
    assert!(
        matches!(given.try_recv(), Err(TryRecvError::Empty)),
        "b4 was asked nothing"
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
    let (app, _given) = workbench(vec![series("b4/probe", &[1])], None);
    assert_eq!(
        bar(&app, 200),
        "p before sending · T trailers · ? commands · q quit"
    );

    let (_repo, mut app, _given, _said) = written_out();
    let panel = "Tab switch · Enter select · r refresh · ? commands · Esc back";
    assert_eq!(bar(&app, 200), panel);
    on_key(&mut app, pressed(KeyCode::BackTab));
    on_key(&mut app, pressed(KeyCode::BackTab));
    assert_eq!(bar(&app, 200), panel, "on every tab");
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Tab));
    on_key(&mut app, pressed(KeyCode::Enter));
    assert_eq!(
        bar(&app, 200),
        "j/k scroll · Enter back · ? commands · Esc close"
    );
    on_key(&mut app, pressed(KeyCode::Enter));
    on_key(&mut app, pressed(KeyCode::Char('?')));
    assert_eq!(bar(&app, 200), "j/k move · Enter do · Esc close");
    on_key(&mut app, pressed(KeyCode::Esc));
    assert_eq!(bar(&app, 200), panel, "back on the panel");

    app.offer = Some(Offer {
        branch: String::from("b4/probe"),
        version: 1,
        said: String::from("nothing to add"),
        apply: None,
        top: 0,
    });
    assert_eq!(bar(&app, 200), "j/k scroll · ? commands · Esc close");
    app.offer.as_mut().expect("the box of the trailers").apply = Some(adding());
    assert_eq!(
        bar(&app, 200),
        "y add · j/k scroll · ? commands · Esc close"
    );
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
