//! Core TUI application state, workbench navigation, thread loading, and worker message dispatch.

use std::io;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

use loreroll_core::Error;
use loreroll_core::local;
use loreroll_core::lore::{LoadInfo, Revalidate, Stage};
use loreroll_core::model::{AnchoredThread, ThreadOrigin};

use super::Outcome;
use super::bench::{Bench, Page, Read};
use super::keys::Palette;
use super::render::Sheet;
use super::view::View;
use super::worker::{Job, Message, said};
use crate::Failure;
/// What the page is about.
pub(super) enum Mode {
    /// A thread, brought in from `source`.
    Open { source: ThreadOrigin },
    /// The series of a repository, as the workbench holds them.
    Bench(Box<Bench>),
}
/// Hands the worker's news to the page. `Some` ends the session.
pub(super) fn inbox(rx: &Receiver<Message>, app: &mut App) -> Result<Option<Outcome>, Failure> {
    loop {
        match rx.try_recv() {
            Ok(Message::Stage(stage)) => app.heard(stage),
            Ok(Message::Loaded(loaded)) => {
                app.done();
                app.loaded(*loaded)?;
            }
            Ok(Message::Surveyed(surveyed)) => {
                app.done();
                app.surveyed(*surveyed)?;
            }
            Ok(Message::Read(read)) => {
                app.done();
                app.read(*read);
            }
            Ok(Message::Signal(signal)) => return Ok(Some(Outcome::Signal(signal))),
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => {
                return Err(
                    io::Error::other("what was asked of the worker never came back").into(),
                );
            }
        }
    }
}

/// What stands between the two bars.
pub(super) enum Phase {
    /// A note, while the worker reads what the page is to show.
    Loading {
        note: String,
    },
    /// A note: there is nothing to place, or it could not be read.
    Idle {
        note: String,
    },
    Showing {
        thread: AnchoredThread,
        view: View,
    },
}
pub(super) struct App {
    /// What the page is about.
    pub(super) mode: Mode,
    pub(super) phase: Phase,
    /// What the page says of the thread beyond what the thread holds.
    pub(super) sheet: Sheet,
    /// The worker's queue.
    pub(super) worker: Sender<Job>,
    /// The jobs still out, the last given last.
    pub(super) out: Vec<&'static str>,
    /// The review the page is about, when it is about one: a series' branch and a version.
    pub(super) about: Option<(String, u32)>,
    /// Whether a thread the cache holds is asked about again.
    pub(super) asks: Revalidate,
    /// Why the thread shown is not the archive's latest word, when it is not.
    pub(super) notice: Option<String>,
    /// What the last key did, until the next one.
    pub(super) remark: Option<String>,
    /// Whether nothing was shown yet: a failure before then is the end.
    pub(super) first: bool,
    /// The commands of what is shown, over it, when they are shown.
    pub(super) palette: Option<Palette>,
}

impl App {
    /// The page before anything was read, with the first job on its way to the worker.
    pub(super) fn start(mode: Mode, asks: Revalidate, worker: Sender<Job>) -> Self {
        let (phase, first) = match &mode {
            Mode::Open { source } => (
                Phase::Loading {
                    note: String::from("loading the thread…"),
                },
                Job::Open {
                    source: source.clone(),
                    revalidate: asks,
                },
            ),
            Mode::Bench(bench) => (
                Phase::Loading {
                    note: String::from("finding the series…"),
                },
                Job::Survey {
                    dir: bench.root().to_path_buf(),
                    revalidate: asks,
                },
            ),
        };
        let mut app = Self {
            mode,
            phase,
            sheet: Sheet::default(),
            worker,
            out: Vec::new(),
            about: None,
            asks: Revalidate::WhenStale,
            notice: None,
            remark: None,
            first: true,
            palette: None,
        };
        app.give(first);
        app
    }

    /// Whether the page is about the series of a repository.
    pub(super) fn is_bench(&self) -> bool {
        matches!(self.mode, Mode::Bench(_))
    }

    /// Whether the thread came from the archive, which can be asked about it again.
    pub(super) fn is_archived(&self) -> bool {
        matches!(
            self.mode,
            Mode::Open {
                source: ThreadOrigin::Lore(_)
            }
        )
    }
    /// Whether a worker is still to report, and so a key is looked for often.
    pub(super) fn is_waiting(&self) -> bool {
        !self.out.is_empty() || matches!(self.phase, Phase::Loading { .. })
    }

    /// What the worker is doing, when it is doing something: the job it took first, the
    /// others waiting behind it.
    pub(super) fn busy(&self) -> Option<String> {
        self.out.first().map(|what| format!("{what}…"))
    }

    /// Gives the job to the worker, and the status line something to say of it.
    pub(super) fn give(&mut self, job: Job) {
        self.out.push(job.what());
        let _ = self.worker.send(job);
    }

    /// Takes the job the worker reported on as done. The worker runs the jobs one after
    /// another, and reports each as it ends: the one reported on is the one out longest, the
    /// others waiting behind it.
    pub(super) fn done(&mut self) {
        if !self.out.is_empty() {
            self.out.remove(0);
        }
        if self.out.is_empty() {
            // Until the reader asks again, a thread the cache holds is asked about only
            // once its copy is stale.
            self.asks = Revalidate::WhenStale;
        }
    }

    /// Takes note of how far the worker is through a job, while it is something to say.
    fn heard(&mut self, stage: Stage) {
        let said = said(stage);
        if said.is_empty() {
            return;
        }
        if let Phase::Loading { note } = &mut self.phase {
            *note = format!("{said}…");
        }
        if let Some(out) = self.out.first_mut() {
            *out = said;
        }
    }

    /// A thread brought in: the page shows it, or keeps the one it has.
    fn loaded(&mut self, loaded: Result<(AnchoredThread, LoadInfo), Error>) -> Result<(), Failure> {
        let (thread, info) = match loaded {
            Ok(loaded) => loaded,
            // That nothing can be shown is the end; that a refresh failed is a remark.
            Err(error) if self.first => return Err(error.into()),
            Err(error) => {
                self.notice = Some(error.to_string());
                return Ok(());
            }
        };
        self.first = false;
        self.notice = info.error.map(|why| format!("cached copy: {why}"));
        if let Phase::Showing {
            thread: before,
            view,
        } = &mut self.phase
        {
            view.rebind(before, &thread);
            *before = thread;
        } else {
            let view = View::new(&thread);
            self.phase = Phase::Showing { thread, view };
        }
        Ok(())
    }

    /// The series as the repository holds them now. The page goes on the one shown, which
    /// stays so by name.
    fn surveyed(
        &mut self,
        surveyed: Result<(local::Workspace, Vec<Read>), Error>,
    ) -> Result<(), Failure> {
        let surveyed = match surveyed {
            Ok(surveyed) => surveyed,
            Err(error) if self.first => return Err(error.into()),
            Err(error) => {
                self.notice = Some(error.to_string());
                return Ok(());
            }
        };
        self.first = false;
        let Mode::Bench(bench) = &mut self.mode else {
            return Ok(());
        };
        let (workspace, reads) = surveyed;
        self.remark = bench
            .adopt(workspace)
            .err()
            .map(|asked| format!("no series b4 prep manages is on a branch named `{asked}`"));
        // What came of each series is kept against the series as the survey found it.
        for read in reads {
            bench.read(read);
        }
        self.enter();
        Ok(())
    }

    /// Keeps what the review of a version came to, and shows it when the page is about it.
    fn read(&mut self, read: Read) {
        let about = self.about.as_ref() == Some(&(read.branch.clone(), read.version));
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        bench.read(read);
        if about {
            self.enter();
        }
    }

    /// Puts the page on what the series shown has: a review read, a note of what its review
    /// comes to, or a note while the worker reads it.
    pub(super) fn enter(&mut self) {
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let Some(series) = bench.current() else {
            self.about = None;
            self.phase = Phase::Idle {
                note: format!("No series b4 prep manages in {}", bench.root().display()),
            };
            return;
        };
        let branch = series.branch.clone();
        let page = bench.page();
        self.about = match &page {
            Page::Review(review) => Some((branch.clone(), review.version)),
            Page::Unread { version, .. } | Page::Coming { version } => {
                Some((branch.clone(), *version))
            }
            Page::NotSent => None,
        };
        match page {
            Page::Review(review) => {
                let thread = review.on_branch();
                self.sheet = bench.sheet(review);
                self.notice = review
                    .notice
                    .clone()
                    .map(|why| format!("cached copy: {why}"));
                let view = View::new(&thread);
                self.phase = Phase::Showing { thread, view };
            }
            Page::NotSent => {
                self.phase = Phase::Idle {
                    note: format!("{branch} has not been sent yet: there is no review to place."),
                };
            }
            Page::Unread { version, why } => {
                self.phase = Phase::Idle {
                    note: format!("The review of v{version} of {branch} could not be read:\n{why}"),
                };
            }
            Page::Coming { version } => {
                self.phase = Phase::Loading {
                    note: format!("reading the review of v{version} of {branch}…"),
                };
                if let Some((_, version)) = bench.wanted() {
                    let job = Job::Review {
                        dir: bench.root().to_path_buf(),
                        series: Box::new(series.clone()),
                        version,
                        revalidate: self.asks,
                    };
                    self.give(job);
                }
            }
        }
    }

    /// The comment under the mark of the column, when the page shows one whose comments can
    /// be ticked.
    pub(super) fn comment_under_the_mark(&self) -> Option<usize> {
        self.sheet.review_of?;
        let Phase::Showing { view, .. } = &self.phase else {
            return None;
        };
        view.rows()[view.cursor()].comment()
    }

    /// Ticks the comment under the mark as seen to, or unticks it, and says which.
    pub(super) fn tick(&mut self) {
        let (Phase::Showing { thread, .. }, Some(version)) = (&self.phase, self.sheet.review_of)
        else {
            return;
        };
        let Some(comment) = self.comment_under_the_mark() else {
            return;
        };
        let Mode::Bench(bench) = &mut self.mode else {
            return;
        };
        let key = thread.comments[comment].comment_key.clone();
        let msgid = thread.comments[comment].msgid.clone();
        match bench.toggle(version, &key, &msgid) {
            Ok(now) => {
                self.sheet.ticked[comment] = now;
                self.remark = Some(if now {
                    String::from("ticked")
                } else {
                    String::from("unticked")
                });
            }
            Err(why) => self.remark = Some(why),
        }
    }

    /// Makes the page show the version before the one shown, or the one after, when the
    /// series sent one.
    pub(super) fn step_version(&mut self, forward: bool) {
        if let Mode::Bench(bench) = &mut self.mode
            && bench.step_version(forward)
        {
            self.enter();
        }
    }

    /// Makes the series before the one shown, or the one after, the one shown.
    pub(super) fn step_series(&mut self, forward: bool) {
        if let Mode::Bench(bench) = &mut self.mode
            && bench.step_series(forward)
        {
            self.enter();
        }
    }

    /// Asks the worker for everything the page is about again.
    pub(super) fn refresh(&mut self) {
        self.asks = Revalidate::Always;
        let job = match &self.mode {
            Mode::Open { source } => Job::Open {
                source: source.clone(),
                revalidate: Revalidate::Always,
            },
            Mode::Bench(bench) => Job::Survey {
                dir: bench.root().to_path_buf(),
                revalidate: Revalidate::Always,
            },
        };
        self.give(job);
    }

    /// Whether the worker can be asked again: it is busy with nothing. `Err` says what it is
    /// busy with.
    pub(super) fn refreshable(&self) -> Result<(), String> {
        match self.busy() {
            Some(what) => Err(format!("{what} wait for its answer")),
            None => Ok(()),
        }
    }
    /// Says why nothing was done on the page.
    pub(super) fn says(&mut self, why: String) {
        self.remark = Some(why);
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    None,
    Quit,
}

/// What answers the keys now. The keys answered, what the action bar says of them and what
/// the commands shown say of them all come from one place for each of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Input {
    /// The page, with nothing over it.
    Page,
    /// The commands of what is under them, over anything: the mark walks them, Enter does
    /// what is under it, and no key goes on to what is under them.
    Palette,
}
