//! Background worker jobs and message protocol.

use std::io;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use loreroll_core::Error;
use loreroll_core::git::Git;
use loreroll_core::local::{self, Series};
use loreroll_core::lore::{Cache, LoadInfo, LoreClient, Revalidate, Stage, load};
use loreroll_core::model::{AnchoredThread, ThreadOrigin};
use loreroll_core::review::{self, Sources};

use super::bench::Read;
/// What the worker reports.
pub(super) enum Message {
    Stage(Stage),
    Loaded(Box<Result<(AnchoredThread, LoadInfo), Error>>),
    Surveyed(Box<Result<(local::Workspace, Vec<Read>), Error>>),
    Read(Box<Read>),
    Signal(i32),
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
        }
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
