//! The dirty-mail regression set: replies as reviewers write them, and where each of their
//! comments must land.

mod common;

use std::sync::Arc;

use common::{load, mail, text};
use loreroll_core::anchor::anchor_thread;
use loreroll_core::model::{
    AnchorConfidence as C, AnchorReason as R, AnchorTarget, AnchoredThread, LineKind,
    MessageSection, MsgId, ThreadOrigin, Trailer,
};

const FROB: &str = "drivers/frob.c";
const SYSFS: &str = "drivers/frob-sysfs.c";
const DEV: &str = "Dev <dev@example.org>";
const REV: &str = "Rev <rev@example.org>";
const PROBE: &str = "@@ -120,5 +120,8 @@ static int frob_probe(struct device *dev)";
const REMOVE: &str = "@@ -200,5 +203,5 @@ static void frob_remove(struct frob *frob)";
const SUSPEND: &str = "@@ -260,5 +263,7 @@ static int frob_suspend(struct device *dev)";

/// Where a comment sits, how sure the engine is, why, and what it says.
type Placed = (AnchorTarget, C, R, String);

fn patch_1() -> String {
    text(&[
        "The return value of frob_enable() was ignored, so a failure left the",
        "device half initialised.",
        "",
        "Two things change:",
        "",
        " - check the return value",
        " - tell the user what went wrong",
        "",
        "Fixes: 123456789abc (\"frob: add enable\")",
        "Signed-off-by: Dev <dev@example.org>",
        "---",
        " drivers/frob.c           | 10 +++++++---",
        " drivers/frob-sysfs.c     |  6 +++---",
        " 2 files changed, 10 insertions(+), 6 deletions(-)",
        "",
        "diff --git a/drivers/frob.c b/drivers/frob.c",
        "index 1111111..2222222 100644",
        "--- a/drivers/frob.c",
        "+++ b/drivers/frob.c",
        PROBE,
        "-\tret = frob_enable(f);",
        "-\treturn 0;",
        "+\tret = frob_enable(f);",
        "+\tif (ret) {",
        "+\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
        "+\t\treturn ret;",
        "+\t}",
        " ",
        " \treturn 0;",
        " }",
        REMOVE,
        " \tmutex_lock(&frob->lock);",
        " \tfrob_power_off(frob);",
        " \tfrob->enabled = false;",
        " \tmutex_unlock(&frob->lock);",
        " }",
        SUSPEND,
        " \tmutex_lock(&frob->lock);",
        " \tfrob_power_off(frob);",
        "+\tif (frob->quirk & QUIRK_RESET_ON_SUSPEND)",
        "+\t\tfrob_reset(frob);",
        " \tmutex_unlock(&frob->lock);",
        " \treturn 0;",
        " }",
        "diff --git a/drivers/frob-sysfs.c b/drivers/frob-sysfs.c",
        "index 3333333..4444444 100644",
        "--- a/drivers/frob-sysfs.c",
        "+++ b/drivers/frob-sysfs.c",
        "@@ -40,4 +40,7 @@ static ssize_t enabled_show(struct device *dev,",
        " \tstruct frob *frob = dev_get_drvdata(dev);",
        " ",
        "-\treturn sprintf(buf, \"%d\\n\", frob->enabled);",
        "+\tint ret = sysfs_emit(buf, \"%d\\n\", frob->enabled);",
        "+",
        "+\tmutex_unlock(&frob->lock);",
        "+\treturn ret;",
        " }",
        "-- ",
        "2.43.0",
    ])
}

fn patch_2() -> String {
    text(&[
        "Document what the driver does about the reset quirk.",
        "",
        "Reviewed-by: Someone <someone@example.org>",
        "Signed-off-by: Dev <dev@example.org>",
        "---",
        " Documentation/frob.rst | 4 ++++",
        " 1 file changed, 4 insertions(+)",
        "",
        "diff --git a/Documentation/frob.rst b/Documentation/frob.rst",
        "new file mode 100644",
        "index 0000000..3333333",
        "--- /dev/null",
        "+++ b/Documentation/frob.rst",
        "@@ -0,0 +1,4 @@",
        "+Frobnicator",
        "+===========",
        "+",
        "+The frobnicator needs a reset before it can be enabled.",
    ])
}

fn series_mails() -> Vec<String> {
    let date = |second: usize| format!("Thu, 01 Jan 1970 00:02:{second:02} +0000");
    let dev = [("From", DEV), ("In-Reply-To", "<cover@example.org>")];
    vec![
        mail(
            &[
                ("From", DEV),
                ("Subject", "[PATCH 0/2] frobnicator: handle reset quirks"),
                ("Date", date(0).as_str()),
                ("Message-ID", "<cover@example.org>"),
            ],
            &text(&["This adds quirks for the frobnicator reset path."]),
        ),
        mail(
            &[
                dev[0],
                ("Subject", "[PATCH 1/2] frobnicator: check the return value"),
                ("Date", date(3).as_str()),
                ("Message-ID", "<p1@example.org>"),
                dev[1],
            ],
            &patch_1(),
        ),
        mail(
            &[
                dev[0],
                (
                    "Subject",
                    "[PATCH 2/2] frobnicator: document the reset quirk",
                ),
                ("Date", date(4).as_str()),
                ("Message-ID", "<p2@example.org>"),
                dev[1],
            ],
            &patch_2(),
        ),
    ]
}

fn reply(msgid: &str, from: &str, parent: &str, minute: usize, body: &str) -> String {
    let date = format!("Thu, 01 Jan 1970 00:{minute:02}:00 +0000");
    mail(
        &[
            ("From", from),
            (
                "Subject",
                "Re: [PATCH 1/2] frobnicator: check the return value",
            ),
            ("Date", date.as_str()),
            ("Message-ID", msgid),
            ("In-Reply-To", parent),
        ],
        body,
    )
}

#[allow(clippy::expect_used)]
fn review(replies: &[String]) -> AnchoredThread {
    let mut mails = series_mails();
    mails.extend_from_slice(replies);
    anchor_thread(
        &load(&mails).expect("the fixture is one thread"),
        ThreadOrigin::Stdin,
    )
}

#[allow(clippy::expect_used)]
fn anchored(mails: &[String]) -> AnchoredThread {
    anchor_thread(
        &load(mails).expect("the fixture is one thread"),
        ThreadOrigin::Stdin,
    )
}

fn placed(thread: &AnchoredThread, msgid: &str) -> Vec<Placed> {
    thread
        .comments
        .iter()
        .filter(|comment| comment.msgid.as_str() == msgid)
        .map(|comment| {
            (
                comment.anchor.target().clone(),
                comment.anchor.confidence(),
                comment.anchor.reason(),
                comment.text.clone(),
            )
        })
        .collect()
}

#[allow(clippy::expect_used)]
/// The `nth` line of the series among those of `path` with this kind and text.
fn line(
    thread: &AnchoredThread,
    path: &str,
    kind: LineKind,
    text: &str,
    nth: usize,
) -> AnchorTarget {
    thread
        .series
        .iter()
        .enumerate()
        .flat_map(move |(series, snapshot)| {
            snapshot.patches.iter().flat_map(move |patch| {
                patch
                    .files
                    .iter()
                    .filter(move |file| file.path == path)
                    .flat_map(|file| &file.hunks)
                    .flat_map(|hunk| &hunk.lines)
                    .filter(move |line| line.kind == kind && line.text == text)
                    .map(move |line| AnchorTarget::Line {
                        series: series as u16,
                        patch_no: patch.patch_no,
                        path: path.to_string(),
                        line: line.id,
                    })
            })
        })
        .nth(nth)
        .expect("the line is in the fixture")
}

fn message(section: MessageSection, line_no: u32) -> AnchorTarget {
    AnchorTarget::CommitMessageLine {
        series: 0,
        patch_no: 1,
        section,
        line_no,
    }
}

fn at(target: AnchorTarget, confidence: C, reason: R, text: &str) -> Placed {
    (target, confidence, reason, text.to_string())
}

fn top_of_patch(reason: R, text: &str) -> Placed {
    at(
        AnchorTarget::Patch {
            series: 0,
            patch_no: 1,
        },
        C::Low,
        reason,
        text,
    )
}

fn trailer(tag: &str, value: &str, from: (&str, &str)) -> Trailer {
    Trailer {
        tag: tag.to_string(),
        value: value.to_string(),
        from_msgid: MsgId::new(from.0),
        author: Arc::from(from.1),
    }
}

fn first_review() -> String {
    reply(
        "<r1@example.org>",
        REV,
        "<p1@example.org>",
        1,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> ",
            "> The return value of frob_enable() was ignored, so a failure left the",
            "> device half initialised.",
            "",
            "Wording: \"half-initialised\" reads better.",
            "",
            "> @@ -120,5 +120,8 @@ static int frob_probe(struct device *dev)",
            ">  \tret = frob_enable(f);",
            "> +\tif (ret) {",
            "> +\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
            "> +\t\treturn ret;",
            "> +\t}",
            "> ",
            "Shouldn't this be dev_warn()?",
            "",
            "-- ",
            "Rev",
        ]),
    )
}

#[test]
fn inline_replies_land_under_their_quote() {
    let thread = review(&[first_review()]);
    assert_eq!(
        placed(&thread, "r1@example.org"),
        [
            at(
                message(MessageSection::Message, 1),
                C::High,
                R::UniqueQuote,
                "Wording: \"half-initialised\" reads better."
            ),
            at(
                AnchorTarget::Hunk {
                    series: 0,
                    patch_no: 1,
                    path: FROB.to_string(),
                    hunk: 0,
                },
                C::Medium,
                R::QuotedBlock,
                "Shouldn't this be dev_warn()?"
            ),
        ]
    );
}

#[test]
fn a_nested_discussion_follows_the_comment_it_answers() {
    let thread = review(&[
        first_review(),
        reply(
            "<r2@example.org>",
            DEV,
            "<r1@example.org>",
            2,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:03:00AM, Rev wrote:",
                "> On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> > @@ -120,5 +120,8 @@ static int frob_probe(struct device *dev)",
                "> > +\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
                "> > +\t\treturn ret;",
                "> > +\t}",
                "> Shouldn't this be dev_warn()?",
                "It has to be dev_err(): the device is unusable afterwards.",
                "",
                "> @@ -200,5 +203,5 @@ static void frob_remove(struct frob *frob)",
                ">  \tfrob->enabled = false;",
                ">  \tmutex_unlock(&frob->lock);",
                ">  }",
                "> ",
                "Unlock after power off, please.",
            ]),
        ),
    ]);
    let dev_warn = AnchorTarget::Hunk {
        series: 0,
        patch_no: 1,
        path: FROB.to_string(),
        hunk: 0,
    };
    assert_eq!(
        placed(&thread, "r2@example.org"),
        [
            at(
                dev_warn,
                C::Medium,
                R::ReplyToComment,
                "It has to be dev_err(): the device is unusable afterwards."
            ),
            at(
                line(&thread, FROB, LineKind::Context, "}", 1),
                C::Medium,
                R::ResolvedByContext,
                "Unlock after power off, please."
            ),
        ]
    );
}

#[test]
fn top_posted_remarks_stay_at_the_top_of_what_they_answer() {
    let thread = review(&[
        reply(
            "<r3@example.org>",
            REV,
            "<p1@example.org>",
            3,
            &text(&[
                "Overall this looks good, but the error handling in probe needs work.",
                "",
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> The return value of frob_enable() was ignored, so a failure left the",
                "> device half initialised.",
                "",
                "-- ",
                "Rev",
            ]),
        ),
        reply(
            "<rc@example.org>",
            REV,
            "<cover@example.org>",
            4,
            &text(&[
                "Queued in my tree, thanks.",
                "",
                "On Wed, Dec 31, 1970 at 11:59:00PM, Dev wrote:",
                "> This adds quirks for the frobnicator reset path.",
            ]),
        ),
    ]);
    assert_eq!(
        placed(&thread, "r3@example.org"),
        [top_of_patch(
            R::TopPosting,
            "Overall this looks good, but the error handling in probe needs work."
        )]
    );
    assert_eq!(
        placed(&thread, "rc@example.org"),
        [at(
            AnchorTarget::Series { series: Some(0) },
            C::Low,
            R::Unbound,
            "Queued in my tree, thanks."
        )]
    );
}

#[test]
fn commit_message_and_notes_are_quoted_like_code() {
    let thread = review(&[reply(
        "<r4@example.org>",
        REV,
        "<p1@example.org>",
        5,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> The return value of frob_enable() was ignored, so a failure left the",
            "> device half initialised.",
            "",
            "\"half initialised\" needs a hyphen.",
            "",
            "> - tell the user what went wrong",
            "That is what the dev_err() call is for.",
            "",
            ">  drivers/frob.c           | 10 +++++++---",
            "That diffstat will not survive a rebase.",
        ]),
    )]);
    assert_eq!(
        placed(&thread, "r4@example.org"),
        [
            at(
                message(MessageSection::Message, 1),
                C::High,
                R::UniqueQuote,
                "\"half initialised\" needs a hyphen."
            ),
            at(
                message(MessageSection::Message, 6),
                C::High,
                R::UniqueQuote,
                "That is what the dev_err() call is for."
            ),
            at(
                message(MessageSection::Notes, 0),
                C::High,
                R::UniqueQuote,
                "That diffstat will not survive a rebase."
            ),
        ]
    );
}

#[test]
fn a_dropped_marker_or_a_dropped_line_costs_only_what_they_hide() {
    let thread = review(&[reply(
        "<r5@example.org>",
        REV,
        "<p1@example.org>",
        6,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> \tif (ret) {",
            "> \t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
            "> \t\treturn ret;",
            "> \t}",
            "A block like this needs a comment.",
            "",
            // The dev_err() line is left out without saying so.
            "> \tif (ret) {",
            "> \t\treturn ret;",
            "> \t}",
            "You dropped a line here.",
            "",
            "> \tret = frob_enable(f);",
            "Rename this, \"frob\" is the device.",
            "",
            "> +\tret = frob_enable(f);",
            "This one is the added line.",
        ]),
    )]);
    assert_eq!(
        placed(&thread, "r5@example.org"),
        [
            at(
                line(&thread, FROB, LineKind::Added, "\t}", 0),
                C::Medium,
                R::ResolvedByContext,
                "A block like this needs a comment."
            ),
            at(
                line(&thread, FROB, LineKind::Added, "\t}", 0),
                C::Medium,
                R::ResolvedByContext,
                "You dropped a line here."
            ),
            at(
                AnchorTarget::File {
                    series: 0,
                    patch_no: 1,
                    path: FROB.to_string(),
                },
                C::Medium,
                R::SameFileAmbiguity,
                "Rename this, \"frob\" is the device."
            ),
            at(
                line(&thread, FROB, LineKind::Added, "\tret = frob_enable(f);", 0),
                C::High,
                R::UniqueQuote,
                "This one is the added line."
            ),
        ]
    );
}

#[test]
fn cut_quotes_are_marked_as_such() {
    let thread = review(&[reply(
        "<r6@example.org>",
        REV,
        "<p1@example.org>",
        7,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> @@ -120,5 +120,8 @@ static int frob_probe(struct device *dev)",
            "> -\tret = frob_enable(f);",
            "> -\treturn 0;",
            "> +\tret = frob_enable(f);",
            "> +\tif (ret) {",
            "[...]",
            "The whole error path needs a rework.",
            "",
            "> [...]\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
            "Not after this change.",
            "",
            "> +\t\tfrob_reset(frob);",
            "[...]",
            "Also check the quirk mask here.",
        ]),
    )]);
    let dev_err = "\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");";
    assert_eq!(
        placed(&thread, "r6@example.org"),
        [
            at(
                line(&thread, FROB, LineKind::Added, "\tif (ret) {", 0),
                C::Medium,
                R::ContextTruncated,
                "The whole error path needs a rework."
            ),
            at(
                line(&thread, FROB, LineKind::Added, dev_err, 0),
                C::Medium,
                R::ResolvedByContext,
                "Not after this change."
            ),
            at(
                line(&thread, FROB, LineKind::Added, "\t\tfrob_reset(frob);", 0),
                C::Medium,
                R::ContextTruncated,
                "Also check the quirk mask here."
            ),
        ]
    );
}

#[test]
fn a_line_with_several_places_names_no_line_until_its_neighbours_settle_it() {
    let thread = review(&[
        // Three times, all in one file: the file is all the comment can be placed on.
        reply(
            "<a1@example.org>",
            REV,
            "<p1@example.org>",
            8,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> \treturn 0;",
                "This should return a negative error code.",
            ]),
        ),
        // Three times in two files, the line below it included: nothing may be picked.
        reply(
            "<a2@example.org>",
            REV,
            "<p1@example.org>",
            8,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> \tmutex_unlock(&frob->lock);",
                "> }",
                "Who drops the reference?",
            ]),
        ),
        // Each line has several places; the two of them together have one.
        reply(
            "<a3@example.org>",
            REV,
            "<p1@example.org>",
            8,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> \tmutex_unlock(&frob->lock);",
                "> \treturn ret;",
                "Where is ret set?",
            ]),
        ),
        // A pair that is itself in two hunks stays unresolved as well.
        reply(
            "<a4@example.org>",
            REV,
            "<p1@example.org>",
            8,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> \tmutex_lock(&frob->lock);",
                "> \tfrob_power_off(frob);",
                "The unlock is missing here.",
            ]),
        ),
    ]);
    let in_frob = AnchorTarget::File {
        series: 0,
        patch_no: 1,
        path: FROB.to_string(),
    };
    assert_eq!(
        placed(&thread, "a1@example.org"),
        [at(
            in_frob.clone(),
            C::Medium,
            R::SameFileAmbiguity,
            "This should return a negative error code."
        )]
    );
    assert_eq!(
        placed(&thread, "a2@example.org"),
        [top_of_patch(R::AmbiguousQuote, "Who drops the reference?")]
    );
    assert_eq!(
        placed(&thread, "a3@example.org"),
        [at(
            line(&thread, SYSFS, LineKind::Added, "\treturn ret;", 0),
            C::Medium,
            R::ResolvedByContext,
            "Where is ret set?"
        )]
    );
    assert_eq!(
        placed(&thread, "a4@example.org"),
        [at(
            in_frob,
            C::Medium,
            R::SameFileAmbiguity,
            "The unlock is missing here."
        )]
    );
}

#[test]
fn a_quoted_hunk_header_and_the_comment_before_settle_a_tie() {
    let thread = review(&[reply(
        "<r8@example.org>",
        REV,
        "<p1@example.org>",
        9,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> @@ -260,5 +263,7 @@ static int frob_suspend(struct device *dev)",
            "> \tmutex_unlock(&frob->lock);",
            "Taken with the lock held?",
            "",
            "> \tmutex_unlock(&frob->lock);",
            "And here?",
        ]),
    )]);
    let unlock = line(
        &thread,
        FROB,
        LineKind::Context,
        "\tmutex_unlock(&frob->lock);",
        1,
    );
    assert_eq!(
        placed(&thread, "r8@example.org"),
        [
            at(
                unlock.clone(),
                C::Medium,
                R::ResolvedByContext,
                "Taken with the lock held?"
            ),
            at(unlock, C::Medium, R::ResolvedByContext, "And here?"),
        ]
    );
}

#[test]
fn braces_alone_and_unknown_code_name_no_line() {
    let thread = review(&[reply(
        "<r9@example.org>",
        REV,
        "<p1@example.org>",
        10,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> +\t}",
            "> +",
            "Even the braces are wrong.",
            "",
            "> +\tret = -EINVAL;",
            "Where does this come from?",
        ]),
    )]);
    assert_eq!(
        placed(&thread, "r9@example.org"),
        [
            top_of_patch(R::QuoteNotFound, "Even the braces are wrong."),
            top_of_patch(R::QuoteNotFound, "Where does this come from?"),
        ]
    );
}

#[test]
fn only_strict_trailers_leave_the_comment() {
    let thread = review(&[
        reply(
            "<t1@example.org>",
            REV,
            "<p2@example.org>",
            11,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:04AM, Dev wrote:",
                "> +The frobnicator needs a reset before it can be enabled.",
                "Capitalize \"Frobnicator\" here as well.",
                "",
                "Fixes: 123456789abc should be added to the first patch.",
                "Reviewed-by: Rev <rev@example.org>",
                "Tested-by: Rev <rev@example.org>",
            ]),
        ),
        reply(
            "<t2@example.org>",
            REV,
            "<p2@example.org>",
            12,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:04AM, Dev wrote:",
                "> +The frobnicator needs a reset before it can be enabled.",
                "",
                "Capitalize \"Frobnicator\" here as well.",
                "",
                "Reviewed-by: Rev <rev@example.org>",
                "Fixes: 123456789abc (\"frob: add enable\")",
            ]),
        ),
        reply(
            "<t3@example.org>",
            REV,
            "<p1@example.org>",
            13,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
                "> The return value of frob_enable() was ignored, so a failure left the",
                "> device half initialised.",
                "",
                "Acked-by: Rev <rev@example.org>",
            ]),
        ),
    ]);
    let documented = line(
        &thread,
        "Documentation/frob.rst",
        LineKind::Added,
        "The frobnicator needs a reset before it can be enabled.",
        0,
    );
    // A paragraph with prose in it is a comment, whatever else it carries.
    let mixed = "Capitalize \"Frobnicator\" here as well.\n\n\
                 Fixes: 123456789abc should be added to the first patch.\n\
                 Reviewed-by: Rev <rev@example.org>\n\
                 Tested-by: Rev <rev@example.org>";
    assert_eq!(
        placed(&thread, "t1@example.org"),
        [at(documented.clone(), C::High, R::UniqueQuote, mixed)]
    );
    assert_eq!(
        placed(&thread, "t2@example.org"),
        [at(
            documented,
            C::High,
            R::UniqueQuote,
            "Capitalize \"Frobnicator\" here as well."
        )]
    );
    assert!(placed(&thread, "t3@example.org").is_empty());
    let patches = &thread.series[0].patches;
    assert_eq!(
        patches[0].trailers,
        [
            trailer(
                "Fixes",
                "123456789abc (\"frob: add enable\")",
                ("p1@example.org", DEV)
            ),
            trailer(
                "Signed-off-by",
                "Dev <dev@example.org>",
                ("p1@example.org", DEV)
            ),
            trailer("Acked-by", "Rev <rev@example.org>", ("t3@example.org", REV)),
        ]
    );
    assert_eq!(
        patches[1].trailers,
        [
            trailer(
                "Reviewed-by",
                "Someone <someone@example.org>",
                ("p2@example.org", DEV)
            ),
            trailer(
                "Signed-off-by",
                "Dev <dev@example.org>",
                ("p2@example.org", DEV)
            ),
            trailer(
                "Reviewed-by",
                "Rev <rev@example.org>",
                ("t2@example.org", REV)
            ),
            trailer(
                "Fixes",
                "123456789abc (\"frob: add enable\")",
                ("t2@example.org", REV)
            ),
        ]
    );
    // A patch keeps the trailers it was sent with where a reply can quote them.
    assert_eq!(
        patches[0].message[8],
        "Fixes: 123456789abc (\"frob: add enable\")"
    );
}

#[test]
fn a_quote_whose_client_dropped_the_markers_is_still_a_quote() {
    let thread = review(&[reply(
        "<r13@example.org>",
        REV,
        "<p1@example.org>",
        14,
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "+\tif (ret) {",
            "+\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
            "+\t\treturn ret;",
            "+\t}",
            "Please handle the error.",
        ]),
    )]);
    assert_eq!(
        placed(&thread, "r13@example.org"),
        [at(
            line(&thread, FROB, LineKind::Added, "\t}", 0),
            C::Medium,
            R::ResolvedByContext,
            "Please handle the error."
        )]
    );
}

#[test]
fn a_bottom_quoted_mail_without_markers_adds_no_comment() {
    let thread = review(&[reply(
        "<r14@example.org>",
        REV,
        "<p1@example.org>",
        15,
        &text(&[
            "Looks good overall.",
            "",
            "________________________________",
            "From: Dev <dev@example.org>",
            "Sent: Thursday, January 1, 1970 12:02 AM",
            "To: list@example.org",
            "Subject: [PATCH 1/2] frobnicator: check the return value",
            "",
            "The return value of frob_enable() was ignored, so a failure left the",
            "device half initialised.",
            "",
            "-- ",
            "Dev",
        ]),
    )]);
    assert_eq!(
        placed(&thread, "r14@example.org"),
        [top_of_patch(R::TopPosting, "Looks good overall.")]
    );
}

#[test]
fn every_anchor_survives_the_json_round_trip() {
    let cut = first_review();
    let thread = review(&[
        cut,
        reply(
            "<r15@example.org>",
            DEV,
            "<r1@example.org>",
            16,
            &text(&[
                "On Thu, Jan 01, 1970 at 12:03:00AM, Rev wrote:",
                "> Wording: \"half-initialised\" reads better.",
                "Done.",
            ]),
        ),
    ]);
    assert!(
        thread
            .comments
            .iter()
            .all(|comment| comment.anchor.is_valid())
    );
    assert_eq!(thread.comments.len(), 3);
    let json = serde_json::to_string(&thread).unwrap();
    assert_eq!(
        serde_json::from_str::<AnchoredThread>(&json).unwrap(),
        thread
    );
}

#[test]
fn a_block_repeated_up_to_the_end_of_the_series_is_not_read_past_it() {
    let patch = text(&[
        "Check the frobnicator before it is used.",
        "---",
        " a.c | 4 ++++",
        " b.c | 1 +",
        " 2 files changed, 5 insertions(+)",
        "",
        "diff --git a/a.c b/a.c",
        "--- a/a.c",
        "+++ b/a.c",
        "@@ -1,2 +1,6 @@",
        " \tint ret;",
        "+\tdev_warn(dev, \"no frob\");",
        "+\tgoto out;",
        " \treturn 0;",
        "+\tdev_warn(dev, \"no frob\");",
        "+\tgoto out;",
        "diff --git a/b.c b/b.c",
        "--- /dev/null",
        "+++ b/b.c",
        "@@ -0,0 +1,1 @@",
        "+\tdev_warn(dev, \"no frob\");",
        "-- ",
        "2.43.0",
    ]);
    let thread = anchored(&[
        mail(
            &[
                ("From", DEV),
                ("Subject", "[PATCH] frobnicator: warn before bailing out"),
                ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
                ("Message-ID", "<solo@example.org>"),
            ],
            &patch,
        ),
        reply(
            "<r20@example.org>",
            REV,
            "<solo@example.org>",
            3,
            &text(&[
                "> +\tdev_warn(dev, \"no frob\");",
                "> +\tgoto out;",
                "Take the lock here as well.",
            ]),
        ),
    ]);

    // The first quoted line is also the last line of the series, where the block does not
    // continue: reading on there is out of bounds. The block itself has two places, both in
    // `a.c`, and names that file.
    assert_eq!(
        placed(&thread, "r20@example.org"),
        [at(
            AnchorTarget::File {
                series: 0,
                patch_no: 1,
                path: "a.c".to_string()
            },
            C::Medium,
            R::SameFileAmbiguity,
            "Take the lock here as well."
        )]
    );
}

#[test]
fn a_block_whose_other_lines_are_elsewhere_makes_no_line_certain() {
    const ERR: &str = "\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");";
    let first = text(&[
        "Report failures.",
        "---",
        " a.c | 1 +",
        " 1 file changed, 1 insertion(+)",
        "",
        "diff --git a/a.c b/a.c",
        "--- a/a.c",
        "+++ b/a.c",
        "@@ -1,2 +1,3 @@",
        " \tint ret = frob_enable(f);",
        "+\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
        " \treturn ret;",
    ]);
    let second = text(&[
        "Handle the failure.",
        "---",
        " b.c | 2 ++",
        " 1 file changed, 2 insertions(+)",
        "",
        "diff --git a/b.c b/b.c",
        "--- /dev/null",
        "+++ b/b.c",
        "@@ -0,0 +1,2 @@",
        "+\tif (ret) {",
        "+\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
    ]);
    let date = |second: usize| format!("Thu, 01 Jan 1970 00:02:{second:02} +0000");
    let thread = anchored(&[
        mail(
            &[
                ("From", DEV),
                ("Subject", "[PATCH 0/2] frobnicator: report failures"),
                ("Date", date(0).as_str()),
                ("Message-ID", "<cover-2@example.org>"),
            ],
            "Report failures of the frobnicator.",
        ),
        mail(
            &[
                ("From", DEV),
                ("Subject", "[PATCH 1/2] frobnicator: report failures"),
                ("Date", date(3).as_str()),
                ("Message-ID", "<only-err@example.org>"),
                ("In-Reply-To", "<cover-2@example.org>"),
            ],
            &first,
        ),
        mail(
            &[
                ("From", DEV),
                ("Subject", "[PATCH 2/2] frobnicator: handle the failure"),
                ("Date", date(4).as_str()),
                ("Message-ID", "<with-if@example.org>"),
                ("In-Reply-To", "<cover-2@example.org>"),
            ],
            &second,
        ),
        reply(
            "<r19@example.org>",
            REV,
            "<only-err@example.org>",
            5,
            &text(&[
                "> +\tif (ret) {",
                "> +\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
                "Please use dev_warn() here.",
            ]),
        ),
    ]);

    // The reply is to the first patch, where the last quoted line is found: it lands there,
    // settled by nothing more than that. The line above it is not in that patch, so the
    // quote as a whole does not stand there, and the line is not made certain.
    assert_eq!(
        placed(&thread, "r19@example.org"),
        [at(
            line(&thread, "a.c", LineKind::Added, ERR, 0),
            C::Medium,
            R::ResolvedByContext,
            "Please use dev_warn() here."
        )]
    );
}

#[test]
fn a_reply_that_opens_with_pasted_headers_is_placed_all_the_same() {
    const ERR: &str = "\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");";
    let expected = line(&review(&[]), FROB, LineKind::Added, ERR, 0);
    let body = text(&[
        "From: Dev <dev@example.org>",
        "Sent: Thursday, January 1, 1970 12:02:03 AM",
        "",
        "> +\t\tdev_err(dev, \"cannot enable the frobnicator\\n\");",
        "Please use dev_warn() here.",
    ]);

    // A scan for a neighbouring header that ran off the end of the mail would never return,
    // so the reply is placed on a thread of its own and waited for.
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let thread = review(&[reply(
            "<r18@example.org>",
            REV,
            "<p1@example.org>",
            1,
            &body,
        )]);
        let _ = done.send(placed(&thread, "r18@example.org"));
    });
    let found = finished
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("placing the reply ends");

    assert_eq!(
        found,
        [at(
            expected,
            C::High,
            R::UniqueQuote,
            "Please use dev_warn() here."
        )]
    );
}

#[test]
fn a_patch_mailed_again_is_no_comment() {
    let again = mail(
        &[
            ("From", DEV),
            ("Subject", "[PATCH 1/2] frobnicator: check the return value"),
            ("Date", "Thu, 01 Jan 1970 00:02:05 +0000"),
            ("Message-ID", "<p1-again@example.org>"),
            ("In-Reply-To", "<cover@example.org>"),
        ],
        &patch_1(),
    );
    let mut mails = series_mails();
    mails.push(again);

    let thread = anchored(&mails);

    assert!(
        thread.comments.is_empty(),
        "a patch says nothing about the series: {:?}",
        thread.comments
    );
    let first = thread.series[0]
        .patches
        .iter()
        .find(|patch| patch.patch_no == 1)
        .expect("the series has its first patch");
    assert_eq!(first.msgid.as_str(), "p1-again@example.org");
    assert_eq!(thread.series[0].patches.len(), 2);
}

#[test]
fn a_trailer_from_a_reply_to_a_missing_mail_is_kept_for_the_newest_series() {
    let newer = mail(
        &[
            ("From", DEV),
            ("Subject", "[PATCH v2] frobnicator: check the return value"),
            ("Date", "Thu, 01 Jan 1970 00:03:00 +0000"),
            ("Message-ID", "<p1-v2@example.org>"),
        ],
        &patch_1(),
    );
    let word = mail(
        &[
            ("From", REV),
            (
                "Subject",
                "Re: [PATCH v2] frobnicator: check the return value",
            ),
            ("Date", "Thu, 01 Jan 1970 00:04:00 +0000"),
            ("Message-ID", "<r17@example.org>"),
            ("In-Reply-To", "<gone@example.org>"),
        ],
        &text(&["Looks good now.", "", "Reviewed-by: Rev <rev@example.org>"]),
    );
    let mut mails = series_mails();
    mails.extend([newer, word]);

    let thread = anchored(&mails);

    assert_eq!(thread.series.len(), 2);
    assert!(thread.series[0].trailers.is_empty());
    assert_eq!(
        thread.series[1].trailers,
        [trailer(
            "Reviewed-by",
            "Rev <rev@example.org>",
            ("r17@example.org", REV)
        )]
    );
}
