//! A small series with a reply of every kind, for the tests.

use loreroll_core::anchor::anchor_thread;
use loreroll_core::mail::parse_mbox;
use loreroll_core::model::{AnchoredThread, ThreadOrigin};
use loreroll_core::series::Thread;

const DEV: &str = "Dev <dev@example.org>";
const REV: &str = "Rev <rev@example.org>";

const P1: &str = "@@ -120,5 +120,8 @@ static int frob_probe(struct device *dev)";
const REMOVE: &str = "@@ -200,5 +203,5 @@ static void frob_remove(struct frob *frob)";

/// Two patches. The first has an inline comment, a reply to it and a comment on a line
/// that occurs twice; the second a top-posted comment; the series one of its own.
#[allow(clippy::expect_used)]
pub fn thread() -> AnchoredThread {
    let mails = vec![
        mail(
            "[PATCH 0/2] frob: check the return value",
            "cover@example.org",
            None,
            &text(&["Please review.", ""]),
        ),
        mail(
            "[PATCH 1/2] frob: check the return value",
            "p1@example.org",
            Some("cover@example.org"),
            &text(&[
                "Check what frob_enable() returns.",
                "",
                "Signed-off-by: Dev <dev@example.org>",
                "---",
                "diff --git a/drivers/frob.c b/drivers/frob.c",
                "--- a/drivers/frob.c",
                "+++ b/drivers/frob.c",
                P1,
                "-\tret = frob_enable(f);",
                "+\tret = frob_enable(f);",
                "+\tif (ret) {",
                "+\t\tdev_err(dev, \"cannot enable\\n\");",
                "+\t\treturn ret;",
                "+\t}",
                " \treturn 0;",
                " }",
                REMOVE,
                " \tmutex_lock(&frob->lock);",
                "-\tfrob_power_off(frob);",
                "+\tfrob_power_off(frob);",
                " \treturn 0;",
                " }",
            ]),
        ),
        mail(
            "[PATCH 2/2] frob: tell the user",
            "p2@example.org",
            Some("cover@example.org"),
            &text(&[
                "Say what went wrong.",
                "",
                "Signed-off-by: Dev <dev@example.org>",
                "---",
                "diff --git a/drivers/frob-sysfs.c b/drivers/frob-sysfs.c",
                "--- a/drivers/frob-sysfs.c",
                "+++ b/drivers/frob-sysfs.c",
                "@@ -40,3 +40,4 @@ static ssize_t enabled_show(struct kobject *kobj)",
                " \tstruct frob *frob = to_frob(kobj);",
                "+\tint ret;",
                " \treturn sprintf(buf, \"%d\\n\", frob->enabled);",
                " }",
            ]),
        ),
        reply(
            "r1@example.org",
            "p1@example.org",
            &text(&["> +\t\treturn ret;", "> +\t}", "", "Needs a comment."]),
        ),
        reply(
            "r2@example.org",
            "p1@example.org",
            &text(&["> \treturn 0;", "", "Which return is this?"]),
        ),
        reply(
            "r3@example.org",
            "r1@example.org",
            &text(&["> Needs a comment.", "", "Agreed, fixed in v2."]),
        ),
        reply(
            "r4@example.org",
            "p2@example.org",
            &text(&["Looks good, one thing below.", "", "> +\tint ret;"]),
        ),
        reply(
            "r5@example.org",
            "cover@example.org",
            &text(&["Nice series.", "", "Reviewed-by: Rev <rev@example.org>"]),
        ),
    ];
    let parsed = parse_mbox(mbox(&mails).as_bytes()).expect("the mails decode");
    let thread = Thread::new(parsed).expect("the thread holds a series");
    anchor_thread(&thread, ThreadOrigin::Stdin)
}

fn mail(subject: &str, msgid: &str, parent: Option<&str>, body: &str) -> String {
    let mut headers = format!(
        "From: {DEV}\nSubject: {subject}\nDate: Thu, 01 Jan 1970 00:02:03 +0000\nMessage-ID: <{msgid}>\n"
    );
    if let Some(parent) = parent {
        headers.push_str(&format!("References: <{parent}>\n"));
    }
    format!("{headers}\n{body}")
}

fn reply(msgid: &str, parent: &str, body: &str) -> String {
    format!(
        "From: {REV}\nSubject: Re: [PATCH 0/2] frob: check the return value\nDate: Thu, 01 Jan 1970 00:03:00 +0000\nMessage-ID: <{msgid}>\nIn-Reply-To: <{parent}>\n\n{body}"
    )
}

fn text(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

fn mbox(mails: &[String]) -> String {
    mails
        .iter()
        .map(|mail| format!("From mboxrd@z Thu Jan  1 00:00:00 1970\n{mail}\n"))
        .collect()
}

/// Two mails and no patch: whatever is said belongs to the thread.
#[allow(clippy::expect_used)]
pub fn discussion() -> AnchoredThread {
    let mails = vec![
        "From: Dev <dev@example.org>\nSubject: frob and the frobnicator\nMessage-ID: <root@example.org>\n\nWhat became of it?\n".to_string(),
        "From: Rev <rev@example.org>\nSubject: Re: frob and the frobnicator\nMessage-ID: <answer@example.org>\nIn-Reply-To: <root@example.org>\n\n> What became of it?\n\nIt was dropped.\n".to_string(),
    ];
    let parsed = parse_mbox(mbox(&mails).as_bytes()).expect("the mails decode");
    let thread = Thread::new(parsed).expect("the thread is read");
    anchor_thread(&thread, ThreadOrigin::Stdin)
}
