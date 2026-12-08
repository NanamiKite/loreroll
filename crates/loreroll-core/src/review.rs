//! A series as its branch holds it, with the review of one sent version placed on it, and
//! the trailers the review collected, for b4 to add.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::action::execute;
use crate::b4::{Collected, Refusal};
use crate::git::Git;
use crate::local::{LocalPatch, Series, patches};
use crate::lore::{Cache, LoreClient, Revalidate, Stage, load};
use crate::model::{
    Anchor, AnchorReason, AnchoredComment, AnchoredThread, CommentKey, LoreLocator, MsgId,
    PatchFallback, PatchLine, PatchSnapshot, SeriesSnapshot, ThreadOrigin,
};
use crate::project::{Outdated, Place, Placed, Projection, on_series, patch_ids, project};
use crate::store::{Store, Ticks};
use crate::{Error, explain_io};

/// A series as its branch holds it, with the review of one sent version placed on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Review {
    /// The title of the cover letter.
    pub subject: String,
    /// The branch the series is on, as b4 names it.
    pub branch: String,
    /// The version the branch is working towards: one more than the last one sent.
    pub revision: u32,
    /// The patches as the branch holds them, oldest first.
    pub local: Vec<LocalPatch>,
    /// The version whose review this is.
    pub version: u32,
    /// Its thread, as the archive holds it.
    pub thread: AnchoredThread,
    /// Where each of its comments stands on the branch.
    pub projection: Projection,
    /// The comments that are ticked as seen to, per comment segment (with pre-v3 legacy fallback).
    pub ticked: Ticks,
    pub notice: Option<String>,
}

/// What a review comes to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub version: u32,
    /// The Message-ID the thread of the version is under.
    pub msgid: MsgId,
    /// The comments made on the version.
    pub comments: usize,
    /// Of them, the ones ticked as seen to.
    pub ticked: usize,
    /// Of them, the ones that cannot stand where they were sent.
    pub outdated: usize,
    /// Per tag, how many different trailers the version collected.
    pub trailers: BTreeMap<String, usize>,
}

/// Per-comment segment status projected onto the current local branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentStatus {
    pub comment_key: CommentKey,
    pub msgid: MsgId,
    pub segment: usize,
    pub author: Arc<str>,
    pub ticked: bool,
    pub place: Place,
    pub outdated: Option<Outdated>,
}

/// What a review is read with.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    /// The repository the series is in.
    pub git: &'a Git,
    /// The archive the thread comes from.
    pub client: &'a LoreClient,
    /// Where the thread is kept between runs, when it is.
    pub cache: Option<&'a Cache>,
    /// Where the ticks are kept, when they are.
    pub store: Option<&'a Store>,
    /// Whether a thread in the cache is asked about again.
    pub revalidate: Revalidate,
}

/// Brings in the review of `version` of the series and places it on the patches of the
/// branch. The thread is read from `where_at`, and `report` hears of each stage as it starts.
pub fn review(
    series: &Series,
    version: u32,
    where_at: &LoreLocator,
    sources: &Sources<'_>,
    report: &mut dyn FnMut(Stage),
) -> Result<Review, Error> {
    // Nothing is placed on a series whose patches are not known: where it starts is for b4
    // to say, and against nothing every patch and every comment would be sent away as gone.
    if !series.patches_known() {
        let message = match series.unsaid.as_deref() {
            Some(why) => format!("its patches are not known, b4 saying nothing of it: {why}"),
            None => {
                String::from("its patches are not known: b4 does not say where the series starts")
            }
        };
        return Err(Error::Branch {
            branch: series.branch.clone(),
            message,
        });
    }
    let local = patches(sources.git, &series.patches)?;
    let (thread, info) = load(
        sources.client,
        &ThreadOrigin::Lore(where_at.clone()),
        sources.cache,
        sources.revalidate,
        report,
    )?;
    let at = thread
        .series
        .iter()
        .rposition(|sent| sent.version == version)
        .ok_or(Error::NoVersion { version })?;
    let sent = &thread.series[at];
    let ids = patch_ids(sources.git, sent)?;
    let comments = thread
        .comments
        .iter()
        .enumerate()
        .filter(|(_, comment)| on_series(comment, at));
    let projection = project(sent, &ids, &local, comments);
    let ticked = match sources.store {
        Some(store) => store.ticked(series.key(), version)?,
        None => Ticks::default(),
    };
    Ok(Review {
        subject: series.subject().to_string(),
        branch: series.branch.clone(),
        revision: series.cover.tracking.series.revision,
        local,
        version,
        thread,
        projection,
        ticked,
        notice: info.error,
    })
}

impl Review {
    /// The sent version the review is of, and where it is in the thread.
    fn sent(&self) -> Option<(&SeriesSnapshot, usize)> {
        let at = self
            .thread
            .series
            .iter()
            .rposition(|sent| sent.version == self.version)?;
        Some((&self.thread.series[at], at))
    }

    /// What the review comes to.
    pub fn summary(&self) -> Summary {
        let mut trailers: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
        if let Some((sent, _)) = self.sent() {
            let said = sent
                .trailers
                .iter()
                .chain(sent.patches.iter().flat_map(|patch| &patch.trailers));
            for trailer in said {
                trailers
                    .entry(trailer.tag.clone())
                    .or_default()
                    .insert(trailer.value.as_str());
            }
        }
        let comments = &self.projection.comments;
        let ticked = comments
            .iter()
            .filter(|placed| {
                let comment = &self.thread.comments[placed.comment];
                self.ticked.contains(&comment.comment_key, &comment.msgid)
            })
            .count();
        let outdated = comments
            .iter()
            .filter(|placed| placed.outdated.is_some())
            .count();
        Summary {
            version: self.version,
            msgid: match &self.thread.origin {
                ThreadOrigin::Lore(locator) => locator.msgid.clone(),
                _ => MsgId::new(""),
            },
            comments: comments.len(),
            ticked,
            outdated,
            trailers: trailers
                .into_iter()
                .map(|(tag, values)| (tag, values.len()))
                .collect(),
        }
    }

    /// Every review comment segment of this version with its current tick state and local
    /// projection place, in thread order.
    pub fn items(&self) -> Vec<CommentStatus> {
        self.projection
            .comments
            .iter()
            .map(|placed| {
                let comment = &self.thread.comments[placed.comment];
                CommentStatus {
                    comment_key: comment.comment_key.clone(),
                    msgid: comment.msgid.clone(),
                    segment: comment.segment,
                    author: comment.author.clone(),
                    ticked: self.ticked.contains(&comment.comment_key, &comment.msgid),
                    place: placed.place.clone(),
                    outdated: placed.outdated,
                }
            })
            .collect()
    }

    /// The series as the branch holds it, with the comments of the version standing where they
    /// do on it: the form a column shows.
    pub fn on_branch(&self) -> AnchoredThread {
        let Some((sent, at)) = self.sent() else {
            return AnchoredThread {
                origin: self.thread.origin.clone(),
                series: Vec::new(),
                comments: Vec::new(),
            };
        };
        // The patch the branch holds in the place of the one that was sent.
        let number = |local: usize| u16::try_from(local + 1).unwrap_or(u16::MAX);
        let patches: Vec<PatchSnapshot> = self
            .local
            .iter()
            .enumerate()
            .map(|(local, patch)| {
                // What was said of the patch as it was sent hangs on it, trailers included.
                let was = self
                    .projection
                    .patches
                    .iter()
                    .zip(&sent.patches)
                    .find(|(place, _)| place.local() == Some(local))
                    .map(|(_, was)| was);
                PatchSnapshot {
                    patch_no: number(local),
                    // A commit has no Message-ID until it is mailed.
                    msgid: MsgId::new(""),
                    subject: patch.subject.clone(),
                    author: patch.author.clone().into(),
                    date: patch.date,
                    message: patch.message.clone(),
                    notes: patch.notes.clone(),
                    trailers: was.map(|was| was.trailers.clone()).unwrap_or_default(),
                    files: patch.files.clone(),
                }
            })
            .collect();
        let series = u16::try_from(at).unwrap_or(u16::MAX);
        let comments = self
            .projection
            .comments
            .iter()
            .map(|placed| self.on(placed, series, number))
            .collect();
        AnchoredThread {
            origin: self.thread.origin.clone(),
            series: vec![SeriesSnapshot {
                root: sent.root.clone(),
                change_id: sent.change_id.clone(),
                base_commit: sent.base_commit.clone(),
                version: self.revision,
                expected_patches: u16::try_from(patches.len()).map_or(u32::MAX, u32::from),
                subject: self.subject.clone(),
                trailers: sent.trailers.clone(),
                patches,
            }],
            comments,
        }
    }

    /// The comment as it was made, standing where it does on the branch.
    fn on(&self, placed: &Placed, series: u16, number: impl Fn(usize) -> u16) -> AnchoredComment {
        let was = &self.thread.comments[placed.comment];
        let mut on = was.clone();
        on.anchor = match &placed.place {
            Place::Line { local, path, line } => was.anchor.on_line(
                series,
                number(*local),
                PatchLine::Diff {
                    path: path.clone(),
                    line: *line,
                },
            ),
            Place::CommitMessage {
                local,
                section,
                line_no,
            } => was.anchor.on_line(
                series,
                number(*local),
                PatchLine::Message {
                    section: *section,
                    line_no: *line_no,
                },
            ),
            Place::Hunk { local, path, hunk } => {
                let anchor = Anchor::quoted_hunk(series, number(*local), path.clone(), *hunk);
                if was.anchor.reason() == AnchorReason::ReplyToComment {
                    Anchor::inherited(&anchor)
                } else {
                    anchor
                }
            }
            Place::File { local, path } => {
                let anchor = if was.anchor.reason() == AnchorReason::QuotedBlock {
                    Anchor::quoted_file(series, number(*local), path.clone())
                } else {
                    Anchor::file(series, number(*local), path.clone())
                };
                if was.anchor.reason() == AnchorReason::ReplyToComment {
                    Anchor::inherited(&anchor)
                } else {
                    anchor
                }
            }
            // A comment that stood at the top of a patch stands at the top of what is left
            // of it.
            Place::Patch { local: Some(local) } => {
                Anchor::patch(series, number(*local), fallback(was.anchor.reason()))
            }
            // A patch that is gone has no top left: the one of the series stands in.
            Place::Patch { local: None } => Anchor::series(Some(series)),
            Place::Series => Anchor::series(Some(series)),
        };
        on
    }
}

/// Why a comment that stands at the top of a patch does.
fn fallback(reason: AnchorReason) -> PatchFallback {
    match reason {
        AnchorReason::TopPosting => PatchFallback::TopPosting,
        AnchorReason::AmbiguousQuote => PatchFallback::AmbiguousQuote,
        AnchorReason::QuotedBlock => PatchFallback::QuotedBlock,
        _ => PatchFallback::QuoteNotFound,
    }
}

/// The mail of a thread as the cache holds it, written out where b4 reads it. The room for
/// it is made before the mail is, so that whoever made the room can take it away again,
/// whatever came of writing the mail.
#[derive(Debug)]
pub struct Mailbox {
    path: PathBuf,
    /// The thread whose mail is in it, as the cache names it.
    where_at: LoreLocator,
    /// The room: the directory `path` is in.
    kept: tempfile::TempDir,
    /// Held by whoever writes the mail into the room or takes the room away: the two are
    /// never at once, or a mail could be written into a room being taken.
    door: Mutex<()>,
}

/// Two are the same when they are the same room: one directory, for one thread.
impl PartialEq for Mailbox {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.where_at == other.where_at
    }
}

impl Eq for Mailbox {}

impl Mailbox {
    /// A room for the mail of the thread at `where_at`: a directory of the system's, with no
    /// mail in it yet.
    pub fn room(where_at: &LoreLocator) -> Result<Self, Error> {
        let kept = tempfile::tempdir()
            .map_err(|error| explain_io(error, "a directory for the mailbox"))?;
        Ok(Self {
            path: kept.path().join("thread.mbox"),
            where_at: where_at.clone(),
            kept,
            door: Mutex::new(()),
        })
    }

    /// The mailbox, as b4 is told of it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The thread whose mail it is for, which starts at the Message-ID b4 is told of.
    pub fn where_at(&self) -> &LoreLocator {
        &self.where_at
    }

    /// Whether it is for the thread at `where_at`.
    pub fn holds(&self, where_at: &LoreLocator) -> bool {
        self.where_at == *where_at
    }

    /// Writes the mail of its thread into the room, as the cache holds it. `Err` when the
    /// cache holds no whole copy of it, or when the room was taken away first.
    pub fn fill(&self, cache: &Cache) -> Result<(), Error> {
        let _door = self.door.lock().unwrap_or_else(PoisonError::into_inner);
        let mail = cache.mbox(&self.where_at).ok_or(Error::Uncached {
            msgid: self.where_at.msgid.clone(),
        })?;
        fs::write(&self.path, mail).map_err(|error| explain_io(error, "the mailbox for b4"))
    }

    /// Takes the room away while b4 may still be reading the mail: what it has open it goes
    /// on reading, and the directory is gone.
    pub fn remove(&self) {
        let _door = self.door.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = fs::remove_dir_all(self.kept.path());
    }
}

/// Writes the mail of the thread at `where_at`, as the cache holds it, out for b4 to read.
/// `Err` when the cache holds no whole copy of it.
pub fn mailbox(cache: &Cache, where_at: &LoreLocator) -> Result<Mailbox, Error> {
    let mailbox = Mailbox::room(where_at)?;
    mailbox.fill(cache)?;
    Ok(mailbox)
}

/// Asks `b4` about the trailers the review of the thread in `mailbox` collected, and has it
/// add them to the patches when `apply` is set; otherwise b4 is stopped short of that and
/// only lists them. b4 is run in the work tree the branch of the series is checked out in,
/// and is asked for nothing else. `Err` when b4 refused, in its own words.
pub fn trailers(
    series: &Series,
    mailbox: &Mailbox,
    git: &Git,
    apply: bool,
) -> Result<Collected, Error> {
    let refused = |refusal: Refusal| Error::Branch {
        branch: series.branch.clone(),
        message: refusal.to_string(),
    };
    let trailers = series
        .trailers(&mailbox.where_at.msgid, mailbox.path())
        .map_err(refused)?;
    let step = |apply| {
        if apply {
            &trailers.apply.steps[0]
        } else {
            &trailers.preview.steps[0]
        }
    };
    let said =
        execute(step(apply), git.environment()).map_err(|error| refused(Refusal::from(error)))?;
    trailers.read(apply, &said).map_err(refused)
}
