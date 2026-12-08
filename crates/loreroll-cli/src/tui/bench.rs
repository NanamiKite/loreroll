//! The workbench: the series b4 prep manages in a repository, each with the review of a
//! version it sent placed on the patches of its branch.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(test)]
use loreroll_core::local::LocalPatch;
use loreroll_core::local::{Series, Workspace};
use loreroll_core::model::{CommentKey, MsgId};
#[cfg(test)]
use loreroll_core::project::Outdated;
use loreroll_core::review::Review;
use loreroll_core::store::Store;

use super::render::Sheet;

/// Why nothing of a series can be ticked while its state file is closed.
const NO_STORE: &str = "the state file could not be opened, so a tick cannot be kept";

/// What the page of the series shown comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Page<'a> {
    /// The review of a version, placed on the branch.
    Review(&'a Review),
    /// The series sent nothing yet.
    NotSent,
    /// The review of `version` could not be read. This says why.
    Unread { version: u32, why: &'a str },
    /// The review of `version` is still to be read.
    Coming { version: u32 },
}

/// The review of a version of a series, as the worker brings it in.
#[derive(Debug)]
pub struct Read {
    pub branch: String,
    /// The commit the branch was at when the review was placed on it.
    pub tip: String,
    pub version: u32,
    pub result: Result<Review, String>,
}

/// The series of a repository as the workbench holds them.
#[derive(Debug)]
pub struct Bench {
    /// The top level of the work tree the series are in.
    root: PathBuf,
    /// The series, in the workspace's order.
    series: Vec<Series>,
    /// Which one is shown.
    current: usize,
    /// The branch asked for on the command line, until the series are first read.
    wanted: Option<String>,
    /// The version whose review each series shows, by branch.
    shown: BTreeMap<String, u32>,
    /// What the review of each version came to, by branch, by the commit the branch was at
    /// when the review was placed on it, and by version: a review is shown only on the series
    /// it was placed on.
    pages: BTreeMap<(String, String, u32), Result<Review, String>>,
    /// Where the ticks are kept; `None` when the page is shown without a state file.
    store: Option<Arc<Store>>,
}

impl Bench {
    /// The workbench of the repository around `dir`, before anything was read. `wanted` is
    /// the branch asked for on the command line.
    pub fn new(dir: PathBuf, wanted: Option<String>, store: Option<Arc<Store>>) -> Self {
        Self {
            root: dir,
            series: Vec::new(),
            current: 0,
            wanted,
            shown: BTreeMap::new(),
            pages: BTreeMap::new(),
            store,
        }
    }

    /// The series on `branch`, when the workbench holds it.
    pub fn named(&self, branch: &str) -> Option<&Series> {
        self.series.iter().find(|series| series.branch == branch)
    }

    /// The top level of the work tree the series are in.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The series shown.
    pub fn current(&self) -> Option<&Series> {
        self.series.get(self.current)
    }

    /// The series shown, and the version whose review it opens on: the one it was last told
    /// to show, else the last one it sent.
    pub fn opens_on(&self) -> Option<(&Series, u32)> {
        let series = self.series.get(self.current)?;
        let version = self
            .shown
            .get(&series.branch)
            .copied()
            .or_else(|| series.last_sent());
        Some((series, version?))
    }

    /// Where what came of the review of `version` of `series` is kept.
    fn place(&self, series: &Series, version: u32) -> (String, String, u32) {
        (series.branch.clone(), series.tip.clone(), version)
    }

    /// What the page of the series shown comes to.
    pub fn page(&self) -> Page<'_> {
        let Some((series, version)) = self.opens_on() else {
            return Page::NotSent;
        };
        match self.pages.get(&self.place(series, version)) {
            Some(Ok(review)) => Page::Review(review),
            Some(Err(why)) => Page::Unread { version, why },
            None => Page::Coming { version },
        }
    }

    /// The review the page of the series shown is still to be read for.
    pub fn wanted(&self) -> Option<(String, u32)> {
        let (series, version) = self.opens_on()?;
        let held = self.pages.contains_key(&self.place(series, version));
        (!held).then(|| (series.branch.clone(), version))
    }

    /// The series as the repository holds them now. The one shown stays so by name, unless a
    /// branch was asked for on the command line and there is one so named. `Err` names a
    /// branch asked for that is none of them.
    pub fn adopt(&mut self, workspace: Workspace) -> Result<(), String> {
        let before = self.series.get(self.current).map(|s| s.branch.clone());
        let asked = self.wanted.take();
        self.root = workspace.root;
        self.series = workspace.series;
        let at = |name: &str| self.series.iter().position(|series| series.branch == name);
        self.current = asked
            .as_deref()
            .and_then(at)
            .or_else(|| before.as_deref().and_then(at))
            .unwrap_or(0);
        // What is held of a branch that is gone has no page any more, nor has a review placed
        // on a branch that moved on since: it would stand against patches it was not placed on.
        self.shown.retain(|branch, _| at(branch).is_some());
        self.pages
            .retain(|(branch, tip, _), _| at(branch).is_some_and(|i| self.series[i].tip == *tip));
        match asked {
            Some(asked) if at(&asked).is_none() => Err(asked),
            _ => Ok(()),
        }
    }

    /// Keeps what the review of a version of a series came to. What came of a series that
    /// moved on since is not kept: it was placed on patches the series no longer holds.
    pub fn read(&mut self, read: Read) {
        if self
            .named(&read.branch)
            .is_some_and(|series| series.tip != read.tip)
        {
            return;
        }
        self.pages
            .insert((read.branch, read.tip, read.version), read.result);
    }

    /// Makes the page show the version before the one shown, or the one after, when the series
    /// sent one. `false` when there is none that way.
    pub fn step_version(&mut self, forward: bool) -> bool {
        let Some(series) = self.series.get(self.current) else {
            return false;
        };
        let versions = series.versions();
        let shown = self
            .shown
            .get(&series.branch)
            .copied()
            .or_else(|| series.last_sent());
        let Some(shown) = shown else {
            return false;
        };
        let next = match versions.iter().position(|version| *version == shown) {
            Some(at) => {
                let to = if forward {
                    at + 1
                } else {
                    at.saturating_sub(1)
                };
                if to == at || to >= versions.len() {
                    return false;
                }
                versions[to]
            }
            // The version shown is one the series no longer says it sent: the last one is.
            None => match series.last_sent() {
                Some(last) if last != shown => last,
                _ => return false,
            },
        };
        self.shown.insert(series.branch.clone(), next);
        true
    }

    /// Makes the series before the one shown, or the one after, the one shown. `false` when
    /// there is none that way.
    pub fn step_series(&mut self, forward: bool) -> bool {
        let last = self.series.len().saturating_sub(1);
        self.current = match (forward, self.current) {
            (true, at) if at < last => at + 1,
            (false, at) if at > 0 => at - 1,
            _ => return false,
        };
        true
    }

    /// What the page says of the review shown beyond what its thread holds.
    pub fn sheet(&self, review: &Review) -> Sheet {
        Sheet {
            branch: Some(review.branch.clone()),
            review_of: Some(review.version),
            ticked: review
                .projection
                .comments
                .iter()
                .map(|placed| {
                    let comment = &review.thread.comments[placed.comment];
                    review.ticked.contains(&comment.comment_key, &comment.msgid)
                })
                .collect(),
            outdated: review
                .projection
                .comments
                .iter()
                .map(|placed| placed.outdated)
                .collect(),
        }
    }

    /// Ticks the comment segment `key` (carried by `msgid`) made on `version` of the series
    /// shown, or unticks it, and says whether it is ticked now. `Err` leaves the page as it
    /// was: when the state file is closed, or the review is no longer held.
    pub fn toggle(
        &mut self,
        version: u32,
        key: &CommentKey,
        msgid: &MsgId,
    ) -> Result<bool, String> {
        let series = &self.series[self.current];
        let store = self.store.as_ref().ok_or_else(|| String::from(NO_STORE))?;
        let place = self.place(series, version);
        let review = self
            .pages
            .get_mut(&place)
            .and_then(|page| page.as_mut().ok());
        let Some(review) = review else {
            return Err(String::from("the review is no longer held"));
        };
        let now = !review.ticked.contains(key, msgid);
        let siblings: Vec<CommentKey> = review
            .projection
            .comments
            .iter()
            .map(|placed| &review.thread.comments[placed.comment])
            .filter(|comment| comment.msgid == *msgid)
            .map(|comment| comment.comment_key.clone())
            .collect();
        store
            .set_ticked(series.key(), version, key, msgid, &siblings, now)
            .map_err(|error| error.to_string())?;
        review.ticked.apply(key, msgid, &siblings, now);
        Ok(now)
    }
}

/// A patch as the branch holds it, changing nothing, for the tests.
#[cfg(test)]
fn patch() -> LocalPatch {
    LocalPatch {
        commit: String::from("patch"),
        subject: String::from("probe: do a thing"),
        author: String::from("Probe <probe@example.org>"),
        date: Some(0),
        message: vec![String::from("Do a thing.")],
        notes: Vec::new(),
        files: Vec::new(),
        patch_id: None,
    }
}

/// A series on `branch` that sent each of `versions`, for the tests.
#[cfg(test)]
pub(super) fn series(branch: &str, versions: &[u32]) -> Series {
    use loreroll_core::git::{Cover, TrackedSeries, Tracking};

    Series {
        branch: branch.to_string(),
        cover: Cover {
            commit: String::from("cover"),
            parent: None,
            lines: vec![String::from("probe: a series")],
            tracking: Tracking {
                series: TrackedSeries {
                    revision: versions.last().map_or(1, |last| last + 1),
                    change_id: Some(format!("20261207-{branch}-dfecd3601f64")),
                    history: versions
                        .iter()
                        .map(|version| {
                            (
                                format!("v{version}"),
                                vec![format!("{branch}-v{version}@example.org")],
                            )
                        })
                        .collect(),
                    ..Default::default()
                },
            },
        },
        base_commit: None,
        tip: String::from("tip"),
        patches: Vec::new(),
        worktree: None,
        dirty: false,
        sent: Vec::new(),
        said: None,
        unsaid: None,
        known: true,
    }
}

/// The review of `version` of the series on `branch`, with every comment of the fixture's
/// thread standing at the top of a patch. `outdated` is marked on the first comment when
/// given.
#[cfg(test)]
pub(super) fn review(branch: &str, version: u32, outdated: Option<Outdated>) -> Review {
    use loreroll_core::project::{Place, Placed, Projection};

    let mut thread = crate::fixture::thread();
    // The thread is the one of that version.
    if let Some(sent) = thread.series.last_mut() {
        sent.version = version;
    }
    let comments = (0..thread.comments.len())
        .map(|comment| Placed {
            comment,
            place: Place::Patch { local: Some(0) },
            outdated: (comment == 0).then_some(outdated).flatten(),
        })
        .collect();
    Review {
        subject: String::from("probe: a series"),
        branch: branch.to_string(),
        revision: version + 1,
        local: vec![patch()],
        version,
        thread,
        projection: Projection {
            patches: Vec::new(),
            comments,
        },
        ticked: Default::default(),
        notice: None,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// The workbench on a repository whose series are `series`.
    fn holding(series: Vec<Series>, store: Option<Arc<Store>>) -> Bench {
        let mut bench = Bench::new(PathBuf::from("/nowhere"), None, store);
        let _ = bench.adopt(workspace(series, "/repo"));
        bench
    }

    fn workspace(series: Vec<Series>, root: &str) -> Workspace {
        Workspace {
            root: PathBuf::from(root),
            current: None,
            series,
            unreadable: Vec::new(),
        }
    }

    fn shown(bench: &Bench) -> Option<&str> {
        bench.current().map(|series| series.branch.as_str())
    }

    fn read(branch: &str, version: u32, tip: &str, result: Result<Review, String>) -> Read {
        Read {
            branch: branch.to_string(),
            tip: tip.to_string(),
            version,
            result,
        }
    }

    /// The first comment of the thread of a review, and the review of `version` holding it,
    /// placed on the branch as it stood at `tip`.
    fn with_comment(branch: &str, version: u32, tip: &str) -> (CommentKey, MsgId, Read) {
        let review = review(branch, version, None);
        let first = &review.thread.comments[0];
        (
            first.comment_key.clone(),
            first.msgid.clone(),
            read(branch, version, tip, Ok(review)),
        )
    }

    #[test]
    fn a_series_that_sent_nothing_has_no_review_to_show() {
        let mut bench = holding(vec![series("b4/probe", &[])], None);
        assert_eq!(bench.page(), Page::NotSent);
        assert_eq!(bench.wanted(), None);
        assert!(!bench.step_version(true));
    }

    #[test]
    fn the_versions_go_one_at_a_time_and_stop_at_the_ends() {
        let mut bench = holding(vec![series("b4/probe", &[1, 2, 3])], None);
        assert_eq!(
            (bench.page(), bench.wanted()),
            (
                Page::Coming { version: 3 },
                Some((String::from("b4/probe"), 3))
            ),
            "the last version sent is opened on"
        );
        assert!(!bench.step_version(true), "nothing is after the last one");
        assert!(bench.step_version(false));
        assert!(bench.step_version(false));
        assert_eq!(
            (bench.page(), bench.wanted()),
            (
                Page::Coming { version: 1 },
                Some((String::from("b4/probe"), 1))
            )
        );
        assert!(
            !bench.step_version(false),
            "nothing is before the first one"
        );

        assert!(bench.step_version(true));
        bench.read(with_comment("b4/probe", 2, "tip").2);
        assert!(matches!(bench.page(), Page::Review(review) if review.version == 2));
        assert_eq!(
            bench.wanted(),
            None,
            "a review in memory is not asked for again"
        );
        assert!(bench.step_version(true));
        assert_eq!(bench.page(), Page::Coming { version: 3 });
    }

    #[test]
    fn the_series_go_one_at_a_time_and_stop_at_the_ends() {
        let mut bench = holding(
            vec![series("b4/probe", &[1]), series("b4/next", &[1])],
            None,
        );
        assert_eq!(shown(&bench), Some("b4/probe"));
        assert!(!bench.step_series(false));
        assert!(bench.step_series(true));
        assert_eq!(shown(&bench), Some("b4/next"));
        assert!(!bench.step_series(true));
        assert!(bench.step_series(false));
        assert_eq!(shown(&bench), Some("b4/probe"));
    }

    #[test]
    fn a_survey_keeps_the_series_shown_by_name_and_drops_what_it_holds_of_one_that_is_gone() {
        let mut bench = holding(
            vec![series("b4/probe", &[1]), series("b4/next", &[1])],
            None,
        );
        bench.read(read(
            "b4/next",
            1,
            "tip",
            Err(String::from("the archive could not be reached")),
        ));
        assert!(bench.step_series(true));
        assert_eq!(
            bench.adopt(workspace(
                vec![series("b4/other", &[1]), series("b4/next", &[2])],
                "/elsewhere"
            )),
            Ok(())
        );
        assert_eq!(shown(&bench), Some("b4/next"), "the series shown stays so");
        assert_eq!(bench.root(), Path::new("/elsewhere"));
        assert_eq!(
            bench.page(),
            Page::Coming { version: 2 },
            "the series was sent again, and that is what is opened on"
        );
    }

    #[test]
    fn a_branch_asked_for_is_opened_on_and_named_when_there_is_none_so() {
        let series = || vec![series("b4/probe", &[1]), series("b4/next", &[1, 2])];
        let mut bench = Bench::new(PathBuf::from("/repo"), Some(String::from("b4/next")), None);
        assert_eq!(bench.adopt(workspace(series(), "/repo")), Ok(()));
        assert_eq!(shown(&bench), Some("b4/next"));
        assert_eq!(bench.adopt(workspace(series(), "/repo")), Ok(()));
        assert_eq!(
            shown(&bench),
            Some("b4/next"),
            "a later survey does not take the branch asked for as asked again"
        );

        let mut bench = Bench::new(PathBuf::from("/repo"), Some(String::from("b4/gone")), None);
        assert_eq!(
            bench.adopt(workspace(series(), "/repo")),
            Err(String::from("b4/gone"))
        );
        assert_eq!(shown(&bench), Some("b4/probe"), "the first one stands in");
    }

    #[test]
    fn a_tick_is_kept_under_the_series_and_turns_back_when_asked_again() {
        let state = tempfile::tempdir().expect("a place for the state");
        let store = Store::open(state.path()).expect("the state file opens");
        let (comment_key, msgid, read) = with_comment("b4/probe", 1, "tip");
        let mut bench = holding(vec![series("b4/probe", &[1])], Some(Arc::new(store)));
        bench.read(read);
        let key = bench
            .current()
            .expect("a series is shown")
            .key()
            .to_string();

        assert_eq!(bench.toggle(1, &comment_key, &msgid), Ok(true));
        let kept = Store::open(state.path()).expect("the state file opens");
        assert!(
            kept.ticked(&key, 1)
                .expect("the ticks are read")
                .contains(&comment_key, &msgid)
        );
        let Page::Review(review) = bench.page() else {
            panic!("the review is in memory");
        };
        assert!(bench.sheet(review).ticked[0], "the page shows the tick");

        assert_eq!(bench.toggle(1, &comment_key, &msgid), Ok(false));
        let kept = Store::open(state.path()).expect("the state file opens");
        assert!(kept.ticked(&key, 1).expect("the ticks are read").is_empty());

        // Without a state file nothing can be ticked, and the page is left as it was.
        let (comment_key, msgid, read) = with_comment("b4/probe", 1, "tip");
        let mut bench = holding(vec![series("b4/probe", &[1])], None);
        bench.read(read);
        assert_eq!(
            bench.toggle(1, &comment_key, &msgid),
            Err(String::from(NO_STORE))
        );
        let Page::Review(review) = bench.page() else {
            panic!("the review is in memory");
        };
        assert!(review.ticked.is_empty());
    }

    #[test]
    fn multi_segment_mail_ticks_independently_across_summary_sheet_and_version_switch() {
        let state = tempfile::tempdir().expect("a place for the state");
        let store = Store::open(state.path()).expect("the state file opens");
        // Build two versions where v1 has two segments from the exact same mail (`msgid`).
        let mut rev1 = review("b4/probe", 1, None);
        let second = {
            let mut dup = rev1.thread.comments[0].clone();
            dup.segment = 1;
            dup.comment_key = CommentKey::new(format!("{}#second#0", dup.msgid));
            dup.text = String::from("Second remark in the same mail.");
            dup
        };
        rev1.thread.comments.truncate(1);
        rev1.thread.comments.push(second);
        rev1.projection.comments = vec![
            loreroll_core::project::Placed {
                comment: 0,
                place: loreroll_core::project::Place::Patch { local: Some(0) },
                outdated: None,
            },
            loreroll_core::project::Placed {
                comment: 1,
                place: loreroll_core::project::Place::Patch { local: Some(0) },
                outdated: None,
            },
        ];
        let k0 = rev1.thread.comments[0].comment_key.clone();
        let k1 = rev1.thread.comments[1].comment_key.clone();
        let mail = rev1.thread.comments[0].msgid.clone();
        assert_eq!(rev1.thread.comments[1].msgid, mail);

        let rev2 = review("b4/probe", 2, None);
        let mut bench = holding(vec![series("b4/probe", &[1, 2])], Some(Arc::new(store)));
        bench.read(read("b4/probe", 2, "tip", Ok(rev2)));
        assert!(bench.step_version(false));
        bench.read(read("b4/probe", 1, "tip", Ok(rev1)));

        // Tick only segment 1 of the shared mail.
        assert_eq!(bench.toggle(1, &k1, &mail), Ok(true));
        let Page::Review(r1) = bench.page() else {
            panic!("v1 is shown");
        };
        assert_eq!(r1.summary().comments, 2);
        assert_eq!(r1.summary().ticked, 1);
        assert_eq!(bench.sheet(r1).ticked, vec![false, true]);
        assert_eq!(
            r1.items()
                .iter()
                .map(|i| (i.segment, i.ticked))
                .collect::<Vec<_>>(),
            vec![(0, false), (1, true)]
        );

        // Switch to v2 and back to v1: v2 is unaffected, v1 sheet rebuilds cleanly.
        assert!(bench.step_version(true));
        let Page::Review(r2) = bench.page() else {
            panic!("v2 is shown");
        };
        assert_eq!(r2.summary().ticked, 0);
        assert!(bench.sheet(r2).ticked.iter().all(|t| !t));

        assert!(bench.step_version(false));
        let Page::Review(r1_again) = bench.page() else {
            panic!("v1 is shown again");
        };
        assert_eq!(bench.sheet(r1_again).ticked, vec![false, true]);
        assert!(!r1_again.ticked.contains(&k0, &mail));
        assert!(r1_again.ticked.contains(&k1, &mail));
    }

    #[test]
    fn a_review_placed_on_a_branch_that_moved_on_is_read_again_and_not_shown_as_it_was() {
        let mut bench = holding(vec![series("b4/probe", &[1, 2])], None);
        // The version before the last one is shown, its review placed on the branch as it
        // stood.
        assert!(bench.step_version(false));
        let (_, _, read) = with_comment("b4/probe", 1, "tip");
        bench.read(read);
        assert!(matches!(bench.page(), Page::Review(review) if review.version == 1));

        // The branch moved on, and the series were read again: the survey brings the review
        // of the version sent last, placed on the branch as it stands now.
        let mut moved = series("b4/probe", &[1, 2]);
        moved.tip = String::from("tip-2");
        assert_eq!(bench.adopt(workspace(vec![moved], "/repo")), Ok(()));
        let (_, _, read) = with_comment("b4/probe", 2, "tip-2");
        bench.read(read);
        assert_eq!(
            bench.page(),
            Page::Coming { version: 1 },
            "the review placed on the branch as it stood is not shown"
        );
        assert_eq!(
            bench.wanted(),
            Some((String::from("b4/probe"), 1)),
            "it is read again for the branch as it stands"
        );

        // What comes of the branch as it stood, now that it moved on, is not kept.
        let (_, _, late) = with_comment("b4/probe", 1, "tip");
        bench.read(late);
        assert_eq!(bench.page(), Page::Coming { version: 1 });

        let (_, _, read) = with_comment("b4/probe", 1, "tip-2");
        bench.read(read);
        assert!(matches!(bench.page(), Page::Review(review) if review.version == 1));
        assert_eq!(bench.wanted(), None);

        // A survey that finds the branch where it was leaves what is held.
        let mut still = series("b4/probe", &[1, 2]);
        still.tip = String::from("tip-2");
        assert_eq!(bench.adopt(workspace(vec![still], "/repo")), Ok(()));
        assert!(matches!(bench.page(), Page::Review(review) if review.version == 1));
        assert_eq!(bench.wanted(), None);
    }
}
