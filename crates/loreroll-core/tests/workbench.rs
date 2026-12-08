//! A series as its branch holds it, with the review of the version it sent placed on it: the
//! archive replaced by a server on this machine.

#[path = "common/archive.rs"]
mod archive;
#[allow(dead_code)]
mod common;
#[path = "common/repo.rs"]
mod repo;

use std::io::Write;
use std::sync::Arc;

use archive::Reply;
use common::{mail, mbox, text};
use loreroll_core::Error;
use loreroll_core::git::TRACKING;
use loreroll_core::local;
use loreroll_core::lore::{Cache, LoreClient, Revalidate};
use loreroll_core::model::{AnchorConfidence, AnchorReason, AnchorTarget, LineKind, ThreadOrigin};
use loreroll_core::project::{Outdated, PatchPlace, Place, Placed};
use loreroll_core::review::{self, Sources};
use loreroll_core::store::Store;
use repo::Repo;

const PATCH: &str = "p1@example.org";
const COMMENT: &str = "r1@example.org";
/// `a.c` as the patch finds it and as it leaves it. The mail and the commit change it alike,
/// so the patch on the branch is the one that was sent.
const BEFORE: &str = "\treturn 0;\n}\n";
const AFTER: &str = "\tint ret = frob_enable(f);\n\tif (ret)\n\t\treturn ret;\n\treturn 0;\n}\n";

/// The cover letter as b4 leaves it once v1 was sent: working towards v2, and remembering
/// the Message-ID v1 went out under, as mail writes it: within angle brackets.
fn cover_sent() -> String {
    format!(
        "probe: check the return value

A series.

{TRACKING}
# This section is used internally by b4 prep for tracking purposes.
{{
  \"series\": {{
    \"revision\": 2,
    \"change-id\": \"20261207-probe-dfecd3601f64\",
    \"prefixes\": [],
    \"history\": {{\"v1\": [\"<{PATCH}>\"]}}
  }}
}}
"
    )
}

/// The thread of v1: the patch, and a reply quoting one of its added lines.
fn thread() -> Vec<u8> {
    mbox(&[
        mail(
            &[
                ("From", "Dev <dev@example.org>"),
                ("Subject", "[PATCH] probe: check the return value"),
                ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
                ("Message-ID", "<p1@example.org>"),
            ],
            &text(&[
                "Check what frob_enable() returns.",
                "---",
                " a.c | 4 +++-",
                "diff --git a/a.c b/a.c",
                "--- a/a.c",
                "+++ b/a.c",
                "@@ -1,2 +1,5 @@",
                "+\tint ret = frob_enable(f);",
                "+\tif (ret)",
                "+\t\treturn ret;",
                " \treturn 0;",
                " }",
            ]),
        ),
        mail(
            &[
                ("From", "Rev <rev@example.org>"),
                ("Subject", "Re: [PATCH] probe: check the return value"),
                ("Date", "Thu, 01 Jan 1970 00:03:00 +0000"),
                ("Message-ID", "<r1@example.org>"),
                ("In-Reply-To", "<p1@example.org>"),
            ],
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> +\tif (ret)",
                "Please check the return value.",
            ]),
        ),
    ])
    .into_bytes()
}

#[allow(clippy::expect_used)]
/// An archive holding the thread of v1. Returns the archive and its address.
fn archive() -> (Arc<archive::Archive>, String) {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder
        .write_all(&thread())
        .expect("memory takes the thread");
    let body = encoder.finish().expect("memory takes the thread");
    let (served, base) = archive::start(Reply::Thread {
        body,
        etag: Some("\"v1\""),
        last_modified: None,
        conditional: true,
    });
    (served, base)
}

/// A repository with the series on `b4/probe`: the cover letter, then a patch for each of
/// `patches`. The first changes `a.c` as the mail does.
fn repo(patches: usize) -> Repo {
    let repo = Repo::new();
    repo.write("a.c", BEFORE);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.commit(&cover_sent());
    if patches > 0 {
        repo.write("a.c", AFTER);
        repo.commit("probe: check the return value");
    }
    repo.git(&["checkout", "-q", "main"]);
    repo
}

/// What the review of v1 of the series comes to, read from `base`.
#[allow(clippy::expect_used)]
fn review(
    repo: &Repo,
    base: &str,
    store: Option<&Store>,
    version: u32,
) -> Result<review::Review, Error> {
    let git = repo.opened();
    let workspace = local::find(&git)?;
    let [series] = &workspace.series[..] else {
        panic!("the repository holds one series");
    };
    let mut where_at = series.thread_of(1)?;
    assert_eq!(where_at.msgid.as_str(), PATCH);
    where_at.base_url = base.to_string();
    let dir = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::new(dir.path(), Store::open(dir.path())?);
    let client = LoreClient::new();
    let sources = Sources {
        git: &git,
        client: &client,
        cache: Some(&cache),
        store,
        revalidate: Revalidate::Always,
    };
    review::review(series, version, &where_at, &sources, &mut |_| {})
}

#[test]
fn the_review_of_the_version_sent_is_placed_on_the_branch() -> Result<(), Error> {
    let (_, base) = archive();
    let repo = repo(1);
    let state = tempfile::tempdir().expect("a place for the state");
    let store = Store::open(state.path())?;
    let git = repo.opened();
    let workspace = local::find(&git)?;
    let series = &workspace.series[0];
    assert_eq!(series.versions(), [1]);
    let initial = review(&repo, &base, Some(&store), 1)?;
    let first_comment = &initial.thread.comments[0];
    assert_eq!(first_comment.msgid.as_str(), COMMENT);
    store.set_ticked(
        series.key(),
        1,
        &first_comment.comment_key,
        &first_comment.msgid,
        std::slice::from_ref(&first_comment.comment_key),
        true,
    )?;

    let review = review(&repo, &base, Some(&store), 1)?;
    assert_eq!(
        review.projection.patches,
        [PatchPlace::Same {
            patch_no: 1,
            local: 0
        }]
    );
    let [placed] = &review.projection.comments[..] else {
        panic!("the thread holds one comment");
    };
    assert!(
        matches!(placed.place, Place::Line { local: 0, .. }),
        "{:?}",
        placed.place
    );
    assert_eq!(placed.outdated, None);

    let shown = review.on_branch();
    let [sent] = &shown.series[..] else {
        panic!("the branch holds one series");
    };
    assert_eq!(
        (sent.version, sent.expected_patches, sent.subject.as_str()),
        (2, 1, "probe: check the return value")
    );
    let [patch] = &sent.patches[..] else {
        panic!("the branch holds one patch");
    };
    assert_eq!(
        (patch.patch_no, patch.msgid.as_str(), patch.subject.as_str()),
        (1, "", "probe: check the return value")
    );
    let [comment] = &shown.comments[..] else {
        panic!("one comment is shown");
    };
    let AnchorTarget::Line {
        series,
        patch_no,
        path,
        line,
    } = comment.anchor.target()
    else {
        panic!("the comment is on a line: {:?}", comment.anchor.target());
    };
    assert_eq!((*series, *patch_no, path.as_str()), (0, 1, "a.c"));
    assert_eq!(
        (comment.anchor.confidence(), comment.anchor.reason()),
        (AnchorConfidence::High, AnchorReason::UniqueQuote)
    );
    let quoted = patch.files[0].hunks[0]
        .lines
        .iter()
        .find(|diff| diff.id == *line)
        .expect("the line is in the patch");
    assert_eq!(
        (quoted.kind, quoted.text.as_str()),
        (LineKind::Added, "\tif (ret)")
    );

    let summary = review.summary();
    assert_eq!(
        (
            summary.version,
            summary.msgid.as_str(),
            summary.comments,
            summary.ticked,
            summary.outdated,
            summary.trailers.len()
        ),
        (1, PATCH, 1, 1, 0, 0)
    );
    Ok(())
}

#[test]
fn comment_keys_survive_preamble_insertion_and_removal_without_shifting_ticks() -> Result<(), Error>
{
    use loreroll_core::anchor::anchor_thread;
    use loreroll_core::mail::parse_mbox;
    use loreroll_core::series::Thread;

    let patch = mail(
        &[
            ("From", "Dev <dev@example.org>"),
            ("Subject", "[PATCH] probe: check the return value"),
            ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
            ("Message-ID", "<p1@example.org>"),
        ],
        &text(&[
            "Check what frob_enable() returns.",
            "---",
            " a.c | 4 +++-",
            "diff --git a/a.c b/a.c",
            "--- a/a.c",
            "+++ b/a.c",
            "@@ -1,2 +1,5 @@",
            "+\tint ret = frob_enable(f);",
            "+\tif (ret)",
            "+\t\treturn ret;",
            " \treturn 0;",
            " }",
        ]),
    );
    let build = |reply_lines: &[&str]| {
        let raw = mbox(&[
            patch.clone(),
            mail(
                &[
                    ("From", "Rev <rev@example.org>"),
                    ("Subject", "Re: [PATCH] probe: check the return value"),
                    ("Date", "Thu, 01 Jan 1970 00:03:00 +0000"),
                    ("Message-ID", "<r-multi@example.org>"),
                    ("In-Reply-To", "<p1@example.org>"),
                ],
                &text(reply_lines),
            ),
        ]);
        let parsed = parse_mbox(raw.as_bytes()).expect("mbox parses");
        let thread = Thread::new(parsed).expect("thread builds");
        anchor_thread(&thread, ThreadOrigin::Stdin)
    };

    // Baseline: two real inline comments (segments 0 and 1).
    let base = build(&[
        "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
        "> +\tint ret = frob_enable(f);",
        "Handle -EPROBE_DEFER here.",
        "",
        "> +\t\treturn ret;",
        "Also log the error before returning.",
    ]);
    assert_eq!(base.comments.len(), 2);
    assert_eq!((base.comments[0].segment, base.comments[1].segment), (0, 1));
    assert_ne!(base.comments[0].comment_key, base.comments[1].comment_key);

    // Persist tick on the second real comment only.
    let state = tempfile::tempdir().expect("state dir");
    let store = Store::open(state.path())?;
    let siblings = vec![
        base.comments[0].comment_key.clone(),
        base.comments[1].comment_key.clone(),
    ];
    store.set_ticked(
        "series-key",
        1,
        &base.comments[1].comment_key,
        &base.comments[1].msgid,
        &siblings,
        true,
    )?;

    // Insert a preamble paragraph before the quoted inline comments so their segment ordinals
    // shift from (0, 1) to (1, 2), and append a signature.
    let shifted = build(&[
        "Hi Dev, quick note before the inline review.",
        "",
        "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
        "> +\tint ret = frob_enable(f);",
        "Handle -EPROBE_DEFER here.",
        "",
        "> +\t\treturn ret;",
        "Also log the error before returning.",
        "-- ",
        "Rev",
    ]);
    assert_eq!(shifted.comments.len(), 3);
    assert_eq!(
        (
            shifted.comments[0].segment,
            shifted.comments[1].segment,
            shifted.comments[2].segment,
        ),
        (0, 1, 2)
    );
    assert_eq!(
        shifted.comments[1].comment_key,
        base.comments[0].comment_key
    );
    assert_eq!(
        shifted.comments[2].comment_key,
        base.comments[1].comment_key
    );

    // Reopen Store: tick stays strictly attached to the second real comment despite ordinal shift.
    drop(store);
    let reopened = Store::open(state.path())?;
    let ticks = reopened.ticked("series-key", 1)?;
    assert!(!ticks.contains(&shifted.comments[0].comment_key, &shifted.comments[0].msgid));
    assert!(!ticks.contains(&shifted.comments[1].comment_key, &shifted.comments[1].msgid));
    assert!(ticks.contains(&shifted.comments[2].comment_key, &shifted.comments[2].msgid));

    // Identical repeated quote+prose in the same mail gets distinct occurrence suffixes (#0, #1).
    let dup = build(&[
        "> \treturn 0;",
        "Nit: drop this.",
        "",
        "> \treturn 0;",
        "Nit: drop this.",
    ]);
    assert_eq!(dup.comments.len(), 2);
    assert_ne!(dup.comments[0].comment_key, dup.comments[1].comment_key);
    assert!(dup.comments[0].comment_key.as_str().ends_with("#0"));
    assert!(dup.comments[1].comment_key.as_str().ends_with("#1"));
    Ok(())
}

#[test]
fn a_comment_on_a_patch_that_is_gone_stands_at_the_top_of_the_series() -> Result<(), Error> {
    let (_, base) = archive();
    let repo = repo(0);
    let review = review(&repo, &base, None, 1)?;
    assert_eq!(
        review.projection.patches,
        [PatchPlace::Gone { patch_no: 1 }]
    );
    assert!(matches!(
        review.projection.comments[..],
        [Placed {
            place: Place::Patch { local: None },
            outdated: Some(Outdated::PatchGone),
            ..
        }]
    ));
    let shown = review.on_branch();
    let [comment] = &shown.comments[..] else {
        panic!("one comment is shown");
    };
    assert_eq!(
        comment.anchor.target(),
        &AnchorTarget::Series { series: Some(0) }
    );
    assert_eq!(review.summary().outdated, 1);
    Ok(())
}

#[test]
fn a_version_the_thread_does_not_hold_is_refused() -> Result<(), Error> {
    let (_, base) = archive();
    let repo = repo(1);
    let refused = review(&repo, &base, None, 2).expect_err("the thread holds v1 only");
    assert_eq!(
        refused.to_string(),
        "the thread holds no version 2 of the series"
    );
    Ok(())
}

#[test]
fn a_version_the_cover_letter_does_not_remember_has_no_thread() -> Result<(), Error> {
    let repo = Repo::new();
    repo.write("a.c", BEFORE);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.commit(repo::COVER);
    repo.git(&["checkout", "-q", "main"]);
    let git = repo.opened();
    let series = &local::find(&git)?.series[0];
    assert!(series.versions().is_empty());
    let refused = series
        .thread_of(1)
        .expect_err("the letter remembers no thread");
    assert_eq!(
        refused.to_string(),
        "the cover letter does not say where the thread of v1 is"
    );
    assert_eq!(series.key(), "20261207-probe-dfecd3601f64");
    assert_eq!(series.subject(), "probe: a series");
    Ok(())
}

#[test]
fn a_series_whose_patches_are_not_known_gets_no_review_placed() -> Result<(), Error> {
    let (_, base) = archive();
    let repo = Repo::new();
    repo.write("a.c", BEFORE);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.write("a.c", AFTER);
    repo.commit("probe: check the return value");
    // b4 keeps the letter as the last commit of the series: where the series starts is for
    // b4 to say, and b4 was not asked.
    repo.commit(&cover_sent());
    repo.git(&[
        "config",
        "branch.b4/probe.b4-prep-cover-strategy",
        "tip-commit",
    ]);
    repo.git(&["checkout", "-q", "main"]);

    let refused = review(&repo, &base, None, 1).expect_err("nothing can be placed");

    assert_eq!(
        refused.to_string(),
        "b4/probe: its patches are not known: b4 does not say where the series starts"
    );
    Ok(())
}

/// b4 keeps the Message-ID as mail writes it. The thread is asked for by the bare identifier,
/// as `open` asks: the one copy serves both, and the archive's word on it holds for both.
#[test]
fn a_thread_the_letter_remembers_within_angle_brackets_is_asked_for_by_its_bare_identifier()
-> Result<(), Error> {
    let (served, base) = archive();
    let repo = repo(1);
    let git = repo.opened();
    let workspace = local::find(&git)?;
    let [series] = &workspace.series[..] else {
        panic!("the repository holds one series");
    };
    let mut where_at = series.thread_of(1)?;
    assert_eq!(where_at.msgid.as_str(), PATCH);
    where_at.base_url = base.clone();
    assert_eq!(
        where_at.thread_url(),
        format!("{base}/all/{PATCH}/t.mbox.gz")
    );

    let held = tempfile::tempdir().expect("a cache directory");
    let cache = Cache::new(held.path(), Store::open(held.path())?);
    let client = LoreClient::new();
    let opened = || {
        review::review(
            series,
            1,
            &where_at,
            &Sources {
                git: &git,
                client: &client,
                cache: Some(&cache),
                store: None,
                revalidate: Revalidate::WhenStale,
            },
            &mut |_| {},
        )
    };

    let first = opened()?;
    assert_eq!(served.seen().len(), 1);
    assert_eq!(served.seen()[0].path, format!("/all/{PATCH}/t.mbox.gz"));

    // Opened again while the archive's word is fresh: from the copy, with nothing asked.
    let again = opened()?;
    assert_eq!(
        (
            first.thread.comments[0].text.as_str(),
            again.thread.comments[0].text.as_str()
        ),
        (
            "Please check the return value.",
            "Please check the return value."
        )
    );
    assert_eq!(served.seen().len(), 1, "the archive is asked once");
    Ok(())
}
