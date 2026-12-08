//! Background worker jobs, message protocol, and mailbox lifetime management.

use std::fmt;
use std::io;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use loreroll_core::Error;
use loreroll_core::b4::{Collected, Refusal};
use loreroll_core::checks::Checks;
use loreroll_core::cover;
use loreroll_core::git::Git;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, Stage, load};
use loreroll_core::model::{AnchoredThread, LoreLocator, ThreadOrigin};
use loreroll_core::preflight;
use loreroll_core::review::{self, Mailbox, Sources};
use loreroll_core::send::{self, Sign};

use super::bench::Read;
use super::flight::Written;
/// What the worker and the thread that ends the session share about the trailers: the room
/// the mailbox for b4 is written in is made before b4 is asked, and is taken away when the
/// offer is over or the session ends, whatever became of asking.
#[derive(Default)]
pub(super) struct Posted {
    /// The room of the offer, until it is over.
    pub(super) room: Option<Arc<Mailbox>>,
}

impl Posted {
    /// Keeps the room an offer is made in, taking the room of the offer before back.
    pub(super) fn hold(&mut self, room: Arc<Mailbox>) {
        self.take_back();
        self.room = Some(room);
    }

    /// Takes the room away. A b4 still reading the mail goes on reading what it has open.
    pub(super) fn take_back(&mut self) {
        if let Some(room) = self.room.take() {
            room.remove();
        }
    }
}

/// Takes the room away when the session leaves, however it leaves.
pub(super) struct Leaving(pub(super) Arc<Mutex<Posted>>);

impl Drop for Leaving {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_back();
    }
}

/// Why b4 rewrote nothing, as the worker last said of it: `None` when it did.
pub(super) fn unadded(rx: &Receiver<Message>) -> Option<String> {
    let mut why = None;
    while let Ok(message) = rx.try_recv() {
        // What else was said on the way, by the worker or by a signal, is nothing to this.
        match message {
            Message::Trailers(asked) => why = asked.result.as_ref().err().cloned(),
            Message::Carried(carried) => why = carried.result.as_ref().err().cloned(),
            _ => {}
        }
    }
    why
}
/// What the worker reports.
pub(super) enum Message {
    Stage(Stage),
    Loaded(Box<Result<(AnchoredThread, LoadInfo), Error>>),
    Surveyed(Box<Result<(local::Workspace, Vec<Read>), Error>>),
    Read(Box<Read>),
    Trailers(Box<Asked>),
    Checked(Box<Checked>),
    Carried(Box<Carried>),
    Wrote(Box<Wrote>),
    Signal(i32),
}

/// What b4 came to about the trailers of a series' review, as the worker brings it in.
#[derive(Debug)]
pub(super) struct Asked {
    pub(super) branch: String,
    pub(super) version: u32,
    /// What came of it, or why b4 was not asked.
    pub(super) result: Result<Collected, String>,
}

/// What b4 came to about the patches of a series before it is sent, as the worker brings it
/// in.
pub(super) struct Checked {
    pub(super) branch: String,
    /// What the checker said of them, or why b4 could not check.
    pub(super) result: Result<Checks, String>,
}

/// What b4 did with the cover letter of a series, as the worker brings it in.
pub(super) struct Carried {
    pub(super) branch: String,
    pub(super) did: Letter,
    /// What b4 said, or why it did nothing.
    pub(super) result: Result<String, String>,
}

/// What b4 wrote instead of sending, as the worker brings it in.
pub(super) struct Wrote {
    pub(super) branch: String,
    /// The messages, or why b4 wrote none.
    pub(super) answer: Result<Written, String>,
}

/// What b4 is asked to do with the cover letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Letter {
    /// Collect into it whom the patches name.
    Collect,
    /// Take it as marked.
    Write,
}

/// What the worker is asked to do. It does one at a time, in the order given.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Job {
    /// Bring the thread in.
    Open {
        source: ThreadOrigin,
        revalidate: Revalidate,
    },
    /// Read the series of the repository around `dir`, with what b4 says of each and the
    /// review of what each sent last.
    Survey {
        dir: PathBuf,
        revalidate: Revalidate,
    },
    /// Read the review of `version` of the series in the repository around `dir`.
    Review {
        dir: PathBuf,
        series: Box<Series>,
        version: u32,
        revalidate: Revalidate,
    },
    /// Ask `b4` which trailers the review of `version` of the series collected, from the
    /// thread the cache holds at `where_at`, written into `room`; with `apply`, have it add
    /// them from what it read.
    Trailers {
        dir: PathBuf,
        series: Box<Series>,
        version: u32,
        where_at: LoreLocator,
        room: Arc<Mailbox>,
        apply: bool,
    },
    /// Have b4 check the patches of the series, in the work tree its branch is checked out
    /// in.
    Check { dir: PathBuf, series: Box<Series> },
    /// Have b4 do `did` to the cover letter of the series. With `kept` — by the place of each
    /// in what the letter names — it is taken as marked.
    Cover {
        dir: PathBuf,
        series: Box<Series>,
        did: Letter,
        kept: Vec<bool>,
    },
    /// Have b4 write the messages of the series out as they would go out, signing them as
    /// `sign` says. Nothing is sent.
    WriteOut {
        dir: PathBuf,
        series: Box<Series>,
        sign: Sign,
    },
}

impl Job {
    /// What it is, as the status line says of it while it is out.
    pub(super) fn what(&self) -> &'static str {
        match self {
            Self::Open {
                revalidate: Revalidate::Always,
                ..
            } => "checking the archive",
            Self::Open { .. } => "loading the thread",
            Self::Survey { .. } => "asking b4 and the archive about the series",
            Self::Review { .. } => "reading the review of a version",
            Self::Trailers { apply: false, .. } => "asking b4 about the trailers",
            Self::Trailers { .. } => "adding the trailers",
            Self::Check { .. } => "checking the patches with b4",
            Self::Cover {
                did: Letter::Collect,
                ..
            } => "having b4 collect whom the series goes to",
            Self::Cover { .. } => "writing the cover letter as marked",
            Self::WriteOut { .. } => "having b4 write the messages out",
        }
    }

    /// Whether the session waits for it at its end. b4 rewrites the commits of the branch, or
    /// writes into a room of the job's: ended with the session, the one would leave the
    /// branch between two states, and the other the room behind.
    pub(super) fn whole(&self) -> bool {
        matches!(
            self,
            Self::Trailers { apply: true, .. } | Self::Cover { .. } | Self::WriteOut { .. }
        )
    }

    /// Does it on the worker's thread. Whatever comes of it, a panic included, is one message:
    /// the interface must not be left waiting for news that never comes.
    pub(super) fn run(self, tx: &Sender<Message>, client: &LoreClient, cache: Option<&Cache>) {
        let said = tx.clone();
        let mut report = move |stage| {
            let _ = said.send(Message::Stage(stage));
        };
        let message = match self {
            Job::Open { source, revalidate } => {
                Message::Loaded(Box::new(caught("the thread", || {
                    load(client, &source, cache, revalidate, &mut report)
                })))
            }
            Job::Survey { dir, revalidate } => {
                Message::Surveyed(Box::new(caught("the series", || {
                    survey(&dir, client, cache, revalidate, &mut report)
                })))
            }
            Job::Review {
                dir,
                series,
                version,
                revalidate,
            } => Message::Read(Box::new(Read {
                branch: series.branch.clone(),
                tip: series.tip.clone(),
                version,
                result: caught("the review", || {
                    Git::at(&dir).and_then(|git| {
                        read(
                            &git,
                            &series,
                            version,
                            client,
                            cache,
                            revalidate,
                            &mut report,
                        )
                    })
                })
                .map_err(|error| error.to_string()),
            })),
            Job::Trailers {
                dir,
                series,
                version,
                where_at,
                room,
                apply,
            } => Message::Trailers(Box::new(Asked {
                branch: series.branch.clone(),
                version,
                result: caught("the trailers", || {
                    Git::at(&dir)
                        .and_then(|git| trailers(&git, &series, &where_at, cache, &room, apply))
                })
                .map_err(|error| error.to_string()),
            })),
            Job::Check { dir, series } => Message::Checked(Box::new(Checked {
                branch: series.branch.clone(),
                result: tried("the check", || {
                    preflight::check(&Git::at(&dir).map_err(in_words)?, &series)
                }),
            })),
            Job::Cover {
                dir,
                series,
                did,
                kept,
            } => Message::Carried(Box::new(Carried {
                branch: series.branch.clone(),
                did,
                result: tried("the cover letter", || {
                    let git = Git::at(&dir).map_err(in_words)?;
                    // Kept until b4 has taken it: the draft goes with the work that wrote it.
                    let draft = match did {
                        Letter::Write => {
                            Some(cover::draft(&git, &series, &kept).map_err(in_words)?)
                        }
                        Letter::Collect => None,
                    };
                    let plan = match &draft {
                        Some(draft) => draft.write(&series)?,
                        None => cover::collect(&series)?,
                    };
                    let said = crate::ran(&plan, git.environment()).map_err(in_words)?;
                    match &draft {
                        // b4 stores what its editor hands back: what it says of that is checked
                        // against the branch.
                        Some(draft) if !draft.taken(&git, &series)? => Err(Refusal::Other(
                            format!("b4 left the letter as it was. b4 said:\n{said}"),
                        )),
                        _ => Ok(said),
                    }
                }),
            })),
            Job::WriteOut { dir, series, sign } => Message::Wrote(Box::new(Wrote {
                branch: series.branch.clone(),
                // The series as the repository holds it while b4 is asked, whatever the page
                // was told of it last: the messages stand for that one, as on the command line.
                answer: tried("what would go out", || {
                    let git = Git::at(&dir).map_err(in_words)?;
                    let preview = send::preview(&git, &series, sign)?;
                    Written::of(&preview).map_err(in_words)
                }),
            })),
        };
        let _ = tx.send(message);
    }
}

/// Runs `work`, and takes a panic in it as a failure that says so.
pub(super) fn caught<T>(
    context: &str,
    work: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    match panic::catch_unwind(panic::AssertUnwindSafe(work)) {
        Ok(done) => done,
        Err(panic) => Err(Error::Io {
            context: String::from(context),
            source: io::Error::other(panicked(panic.as_ref())),
        }),
    }
}

/// The text of a panic's payload.
fn panicked(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        String::from("it panicked")
    }
}

/// Runs `work`, and takes a panic in it as a failure that says so: whatever comes back is
/// in words, for the page to say.
fn tried<T, E: fmt::Display>(
    context: &str,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, String> {
    match panic::catch_unwind(panic::AssertUnwindSafe(work)) {
        Ok(done) => done.map_err(|refused| refused.to_string()),
        Err(panic) => Err(format!("{context}: {}", panicked(panic.as_ref()))),
    }
}

/// Why b4 did nothing, in the words of whatever knew.
fn in_words(error: impl fmt::Display) -> Refusal {
    Refusal::Other(error.to_string())
}

/// The series of the repository around `dir`, with what b4 says of each and what the review
/// of the version it sent last came to.
fn survey(
    dir: &Path,
    client: &LoreClient,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<(local::Workspace, Vec<Read>), Error> {
    let git = Git::at(dir)?;
    let mut workspace = local::find(&git)?;
    for series in &mut workspace.series {
        // What only b4 knows is asked of b4. A refusal stays with the series: the rest is
        // read all the same.
        let _ = local::ask(&git, series);
    }
    let reads = workspace
        .series
        .iter()
        .filter_map(|series| {
            let version = series.last_sent()?;
            Some(Read {
                branch: series.branch.clone(),
                tip: series.tip.clone(),
                version,
                result: read(&git, series, version, client, cache, revalidate, report)
                    .map_err(|error| error.to_string()),
            })
        })
        .collect();
    Ok((workspace, reads))
}

/// The review of `version` of the series, read from the archive and placed on the branch.
#[allow(clippy::too_many_arguments)]
fn read(
    git: &Git,
    series: &Series,
    version: u32,
    client: &LoreClient,
    cache: Option<&Cache>,
    revalidate: Revalidate,
    report: &mut dyn FnMut(Stage),
) -> Result<review::Review, Error> {
    let where_at = series.thread_of(version)?;
    review::review(
        series,
        version,
        &where_at,
        &Sources {
            git,
            client,
            cache,
            store: cache.map(Cache::store),
            revalidate,
        },
        report,
    )
}

/// Asks `b4` about the trailers the review of the thread at `where_at` collected, and has it
/// add them when `apply` is set. b4 reads the thread from the mailbox in `room`, which the
/// thread that gives the job made: with `apply` that is the one the offer was made from.
fn trailers(
    git: &Git,
    series: &Series,
    where_at: &LoreLocator,
    cache: Option<&Cache>,
    room: &Mailbox,
    apply: bool,
) -> Result<Collected, Error> {
    if apply {
        // What was listed is what is added: the mailbox the offer was made from.
        if !room.holds(where_at) || !room.path().is_file() {
            return Err(Error::Uncached {
                msgid: where_at.msgid.clone(),
            });
        }
        return review::trailers(series, room, git, true);
    }
    let cache = cache.ok_or(Error::Uncached {
        msgid: where_at.msgid.clone(),
    })?;
    room.fill(cache)?;
    review::trailers(series, room, git, false)
}

/// How far the worker is through a job, as the page says of it. Empty when it is nothing
/// to say.
pub(super) fn said(stage: Stage) -> &'static str {
    match stage {
        Stage::Fetching { revalidating } => {
            if revalidating {
                "checking the archive"
            } else {
                "fetching from the archive"
            }
        }
        Stage::UpToDate => "",
        Stage::Decoding => "decoding",
        Stage::Placing => "placing the replies",
    }
}
