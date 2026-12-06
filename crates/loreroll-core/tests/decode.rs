//! Raw mail on its way to a series snapshot: quoting, MIME, charsets, flowed text, binding.

mod common;

use common::{load, mail, text};
use loreroll_core::Error;
use loreroll_core::mail::parse_mbox;
use loreroll_core::model::{DiffLineId, FileStatus, LineKind, MsgId};
use loreroll_core::series::{Binding, Thread};

const MINIMAL_PATCH: &str =
    "Do the thing.\n---\ndiff --git a/a.c b/a.c\n--- a/a.c\n+++ b/a.c\n@@ -1 +1,2 @@\n x\n+y\n";

fn series(thread: &Thread) -> Vec<loreroll_core::model::SeriesSnapshot> {
    let mut next_id = DiffLineId::FIRST;
    thread.build_series(&mut next_id)
}

fn patch_mail() -> String {
    mail(
        &[
            ("From", "Dev <dev@example.org>"),
            ("To", "list@example.org"),
            ("Subject", "[PATCH 1/2] frobnicator: add reset quirk"),
            ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
            ("Message-ID", "<patch-1@example.org>"),
            ("Content-Type", "text/plain; charset=\"utf-8\""),
        ],
        &text(&[
            ">From the beginning this hung. Handle it.",
            "",
            "Signed-off-by: Dev <dev@example.org>",
            "---",
            " drivers/frob.c | 2 ++",
            " 1 file changed, 2 insertions(+)",
            "",
            "diff --git a/drivers/frob.c b/drivers/frob.c",
            "index 1111111..2222222 100644",
            "--- a/drivers/frob.c",
            "+++ b/drivers/frob.c",
            "@@ -120,4 +120,6 @@ static int frob_probe(struct device *dev)",
            " \tret = frob_enable(f);",
            "+\tif (ret)",
            "+\t\treturn ret;",
            " \tusleep_range(1000, 2000);",
            " ",
            " \treturn 0;",
            "-- ",
            "2.43.0",
        ]),
    )
}

fn reply_mail() -> String {
    mail(
        &[
            ("From", "Rev <rev@example.org>"),
            ("Subject", "Re: [PATCH 1/2] frobnicator: add reset quirk"),
            ("Date", "Thu, 01 Jan 1970 00:03:04 +0000"),
            ("Message-ID", "<reply-1@example.org>"),
            ("In-Reply-To", "<patch-1@example.org>"),
            ("References", "<cover@example.org> <patch-1@example.org>"),
            ("Content-Type", "text/plain; charset=us-ascii"),
        ],
        &text(&[
            "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:",
            "> +\tif (ret)",
            "> +\t\treturn ret;",
            "Needs a comment.",
            "",
            "-- ",
            "Rev",
        ]),
    )
}

#[test]
fn patch_mail_decodes_into_a_snapshot() -> Result<(), Error> {
    let thread = load(&[patch_mail()])?;
    let series = series(&thread);
    assert_eq!(series.len(), 1);
    assert_eq!((series[0].version, series[0].expected_patches), (1, 2));
    assert_eq!(series[0].root.as_str(), "patch-1@example.org");
    let patch = &series[0].patches[0];
    assert_eq!(patch.patch_no, 1);
    assert_eq!(patch.subject, "frobnicator: add reset quirk");
    assert_eq!(patch.author.as_ref(), "Dev <dev@example.org>");
    assert_eq!(patch.date, Some(123));
    assert_eq!(
        patch.message,
        [
            "From the beginning this hung. Handle it.",
            "",
            "Signed-off-by: Dev <dev@example.org>",
        ]
    );
    assert_eq!(
        patch.notes,
        [" drivers/frob.c | 2 ++", " 1 file changed, 2 insertions(+)"]
    );
    let file = &patch.files[0];
    assert_eq!(
        (
            file.path.as_str(),
            file.old_path.as_ref(),
            file.status,
            file.binary
        ),
        ("drivers/frob.c", None, FileStatus::Modified, false)
    );
    let hunk = &file.hunks[0];
    assert_eq!(
        hunk.section.as_deref(),
        Some("static int frob_probe(struct device *dev)")
    );
    let lines: Vec<(LineKind, &str, Option<u32>, Option<u32>)> = hunk
        .lines
        .iter()
        .map(|line| (line.kind, line.text.as_str(), line.old_no, line.new_no))
        .collect();
    assert_eq!(
        lines,
        [
            (
                LineKind::Context,
                "\tret = frob_enable(f);",
                Some(120),
                Some(120)
            ),
            (LineKind::Added, "\tif (ret)", None, Some(121)),
            (LineKind::Added, "\t\treturn ret;", None, Some(122)),
            (
                LineKind::Context,
                "\tusleep_range(1000, 2000);",
                Some(121),
                Some(123)
            ),
            (LineKind::Context, "", Some(122), Some(124)),
            (LineKind::Context, "\treturn 0;", Some(123), Some(125)),
        ]
    );
    Ok(())
}

#[test]
fn reply_headers_bind_it_to_the_patch_it_answers() -> Result<(), Error> {
    let thread = load(&[patch_mail(), reply_mail()])?;
    let reply = &thread.mails[1];
    assert_eq!(reply.msgid.as_str(), "reply-1@example.org");
    assert_eq!(
        reply.in_reply_to.as_ref().map(MsgId::as_str),
        Some("patch-1@example.org")
    );
    let references: Vec<&str> = reply.references.iter().map(MsgId::as_str).collect();
    assert_eq!(references, ["cover@example.org", "patch-1@example.org"]);
    assert_eq!(reply.date, Some(184));
    let quoted: Vec<(u8, &str)> = reply
        .body
        .iter()
        .map(|line| (line.depth, line.text.as_str()))
        .collect();
    assert_eq!(
        quoted,
        [
            (0, "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:"),
            (1, "+\tif (ret)"),
            (1, "+\t\treturn ret;"),
            (0, "Needs a comment."),
            (0, ""),
            (0, "-- "),
            (0, "Rev"),
        ]
    );
    assert_eq!(
        thread.binding(&series(&thread)),
        [Binding {
            series: Some(0),
            patch_no: Some(1)
        }; 2]
    );
    Ok(())
}

fn simple_patch(msgid: &str, parent: Option<&str>, subject: &str, minute: usize) -> String {
    let date = format!("Thu, 01 Jan 1970 00:0{minute}:00 +0000");
    let mut headers = vec![
        ("From", "Dev <dev@example.org>"),
        ("Subject", subject),
        ("Date", date.as_str()),
        ("Message-ID", msgid),
    ];
    if let Some(parent) = parent {
        headers.push(("In-Reply-To", parent));
    }
    mail(&headers, MINIMAL_PATCH)
}

#[test]
fn a_cover_letter_from_b4_names_the_series_and_what_it_applies_to() -> Result<(), Error> {
    let cover = mail(
        &[
            ("From", "Ada Stone <ada@example.org>"),
            ("Subject", "[PATCH 0/2] frob: check the device"),
            ("Date", "Thu, 01 Jan 1970 00:20:00 +0000"),
            ("Message-ID", "<cover@example.org>"),
        ],
        &text(&[
            "Check the device before enabling it.",
            "",
            "Signed-off-by: Ada Stone <ada@example.org>",
            "---",
            "Ada Stone (2):",
            "      frob: check the device",
            "      frob: tell the user",
            "",
            " drivers/frob.c | 11 ++++++++++-",
            " 1 file changed, 10 insertions(+), 1 deletion(-)",
            "",
            "---",
            "base-commit: 29beb21c21ada7207692b2d69fc58dcd15dab6e9",
            "change-id: 20261206-frob-a5741cbe43ac",
            "Best regards,",
            "-- ",
            "Ada Stone",
        ]),
    );
    let thread = load(&[
        cover,
        simple_patch(
            "<p-1@example.org>",
            Some("<cover@example.org>"),
            "[PATCH 1/2] frob: check the device",
            21,
        ),
        simple_patch(
            "<p-2@example.org>",
            Some("<cover@example.org>"),
            "[PATCH 2/2] frob: tell the user",
            22,
        ),
    ])?;
    let series = series(&thread);
    assert_eq!(series.len(), 1);
    assert_eq!(
        series[0].change_id.as_deref(),
        Some("20261206-frob-a5741cbe43ac")
    );
    assert_eq!(
        series[0].base_commit.as_deref(),
        Some("29beb21c21ada7207692b2d69fc58dcd15dab6e9")
    );
    Ok(())
}

#[test]
fn replies_and_older_versions_form_their_own_series() -> Result<(), Error> {
    let cover = mail(
        &[
            ("Subject", "[PATCH v2 0/2] frobnicator: reset quirks"),
            ("Date", "Thu, 01 Jan 1970 00:20:00 +0000"),
            ("Message-ID", "<cover-v2@example.org>"),
        ],
        &text(&[
            "This adds quirks.",
            "",
            "Change-Id: I-frobnicate",
            "---",
            "",
            " frobnicator.c | 1 +",
        ]),
    );
    let suggestion = "Re: [PATCH v2 1/2] frobnicator: a";
    let thread = load(&[
        cover,
        simple_patch(
            "<p-v2-1@example.org>",
            Some("<cover-v2@example.org>"),
            "[PATCH v2 1/2] frobnicator: a",
            21,
        ),
        simple_patch(
            "<p-v2-2@example.org>",
            Some("<cover-v2@example.org>"),
            "[PATCH v2 2/2] frobnicator: b",
            22,
        ),
        simple_patch(
            "<p-v1-1@example.org>",
            None,
            "[PATCH 1/2] frobnicator: a",
            10,
        ),
        simple_patch(
            "<r@example.org>",
            Some("<p-v2-1@example.org>"),
            suggestion,
            23,
        ),
        simple_patch(
            "<rc@example.org>",
            Some("<cover-v2@example.org>"),
            "Re: [PATCH v2 0/2] frobnicator: reset quirks",
            24,
        ),
    ])?;
    let series = series(&thread);
    let shape: Vec<(u32, u32, Vec<u16>)> = series
        .iter()
        .map(|snapshot| {
            (
                snapshot.version,
                snapshot.expected_patches,
                snapshot
                    .patches
                    .iter()
                    .map(|patch| patch.patch_no)
                    .collect(),
            )
        })
        .collect();
    assert_eq!(shape, [(1, 2, vec![1]), (2, 2, vec![1, 2])]);
    assert_eq!(series[1].root.as_str(), "cover-v2@example.org");
    assert_eq!(series[1].subject, "frobnicator: reset quirks");
    assert_eq!(series[1].change_id.as_deref(), Some("I-frobnicate"));
    // A diff inside a reply is a suggestion, not a patch of the series.
    assert_eq!(
        thread.binding(&series)[4],
        Binding {
            series: Some(1),
            patch_no: Some(1)
        }
    );
    assert_eq!(
        thread.binding(&series)[5],
        Binding {
            series: Some(1),
            patch_no: None
        }
    );
    let order: Vec<&str> = thread
        .order()
        .into_iter()
        .map(|pos| thread.mails[pos].msgid.as_str())
        .collect();
    assert_eq!(
        order,
        [
            "cover-v2@example.org",
            "p-v2-1@example.org",
            "r@example.org",
            "p-v2-2@example.org",
            "rc@example.org",
            "p-v1-1@example.org"
        ]
    );
    Ok(())
}

#[test]
fn attached_diff_and_notes_are_read_from_a_multipart_patch() -> Result<(), Error> {
    let thread = load(&[mail(
        &[
            ("Subject", "[PATCH] frobnicator: one"),
            ("Message-ID", "<single@example.org>"),
            ("MIME-Version", "1.0"),
            ("Content-Type", "multipart/mixed; boundary=\"----b\""),
        ],
        &text(&[
            "------b",
            "Content-Type: text/plain; charset=utf-8",
            "",
            "Add the thing.",
            "---",
            "Notes:",
            "\tApplies on v6.1.",
            "",
            "------b",
            "Content-Type: text/x-patch; name=\"p.diff\"",
            "Content-Disposition: attachment; filename=\"p.diff\"",
            "",
            "diff --git a/a.c b/a.c",
            "--- a/a.c",
            "+++ b/a.c",
            "@@ -1 +1,2 @@",
            " x",
            "+y",
            "------b--",
        ]),
    )])?;
    let series = series(&thread);
    assert_eq!(series.len(), 1);
    let patch = &series[0].patches[0];
    assert_eq!(patch.message, ["Add the thing."]);
    assert_eq!(patch.notes, ["Notes:", "\tApplies on v6.1."]);
    assert_eq!(patch.files[0].path, "a.c");
    assert_eq!(patch.files[0].hunks[0].lines.len(), 2);
    Ok(())
}

#[test]
fn flowed_text_is_unflowed_before_it_is_split() -> Result<(), Error> {
    let thread = load(&[mail(
        &[
            ("Subject", "Re: frobnicator"),
            ("Message-ID", "<flowed@example.org>"),
            (
                "Content-Type",
                "text/plain; charset=UTF-8; format=flowed; delsp=yes",
            ),
        ],
        &text(&[
            "On Thursday, Dev wrote:",
            "> +static int frob_probe(struct device *dev, struct frob_config *cfg, ",
            "> struct platform_device *pdev)",
            "Too many arguments.",
        ]),
    )])?;
    let quoted: Vec<(u8, &str)> = thread.mails[0]
        .body
        .iter()
        .map(|line| (line.depth, line.text.as_str()))
        .collect();
    assert_eq!(
        quoted,
        [
            (0, "On Thursday, Dev wrote:"),
            (
                1,
                "+static int frob_probe(struct device *dev, struct frob_config *cfg,struct platform_device *pdev)"
            ),
            (0, "Too many arguments."),
        ]
    );
    Ok(())
}

#[test]
fn encoded_headers_and_charsets_decode() -> Result<(), Error> {
    let thread = load(&[mail(
        &[
            ("From", "=?UTF-8?B?5byg5LiJ?= <zhang@example.org>"),
            ("Subject", "=?UTF-8?B?W1BBVENIIDEvMl0g5Lit5paH5Li76aKY?="),
            ("Message-ID", "<cjk@example.org>"),
            ("Content-Type", "text/plain; charset=gb2312"),
            ("Content-Transfer-Encoding", "base64"),
        ],
        "1eLKx9bQzsTGwNPv\n",
    )])?;
    let first = &thread.mails[0];
    assert_eq!(first.from.as_ref(), "张三 <zhang@example.org>");
    assert_eq!(first.subject, "[PATCH 1/2] 中文主题");
    let text: Vec<&str> = first.body.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(text, ["这是中文评语"]);
    assert_eq!(first.body[0].depth, 0);
    Ok(())
}

#[test]
fn signed_reply_yields_only_its_text() -> Result<(), Error> {
    let thread = load(&[mail(
        &[
            ("Subject", "Re: [PATCH 1/2] x"),
            ("Message-ID", "<signed@example.org>"),
            (
                "Content-Type",
                "multipart/signed; protocol=\"application/pgp-signature\"; micalg=pgp-sha256; boundary=\"s\"",
            ),
        ],
        &text(&[
            "--s",
            "Content-Type: text/plain; charset=utf-8",
            "",
            "Looks good.",
            "",
            "-- ",
            "Rev",
            "--s",
            "Content-Type: application/pgp-signature",
            "",
            "-----BEGIN PGP SIGNATURE-----",
            "",
            "iQEcBAABCgAGBQJ",
            "-----END PGP SIGNATURE-----",
            "--s--",
            "",
        ]),
    )])?;
    let text: Vec<&str> = thread.mails[0]
        .body
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(text, ["Looks good.", "", "-- ", "Rev"]);
    Ok(())
}

#[test]
fn mail_without_message_id_gets_a_stable_placeholder() -> Result<(), Error> {
    let thread = load(&[
        mail(
            &[("Subject", "Re: x"), ("Message-ID", "<first@example.org>")],
            "one\n",
        ),
        mail(&[("Subject", "Re: x")], "two\n"),
    ])?;
    assert_eq!(thread.mails[0].msgid.as_str(), "first@example.org");
    assert_eq!(thread.mails[1].msgid.as_str(), "missing-1@loreroll.invalid");
    assert_eq!(thread.root.as_str(), "first@example.org");
    Ok(())
}

#[test]
fn empty_thread_is_an_error() {
    assert!(matches!(Thread::new(Vec::new()), Err(Error::EmptyThread)));
    assert!(parse_mbox(&b""[..]).expect("empty mbox is fine").is_empty());
}
