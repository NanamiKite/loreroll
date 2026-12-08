//! Minimized offline regression fixtures derived from real Git, QEMU, and cross-posted
//! mailing-list threads: wrong high-confidence lines, leaked attribution lines, and
//! duplicate messages across lists.

mod common;

use common::{load, mail, text};
use loreroll_core::anchor::anchor_thread;
use loreroll_core::model::{
    AnchorConfidence as C, AnchorReason as R, AnchorTarget, AnchoredThread, LineKind, ThreadOrigin,
};

const AUTHOR: &str = "Author <author@example.org>";
const REVIEWER: &str = "Reviewer <reviewer@example.org>";
const MAINTAINER: &str = "Maintainer <maintainer@example.org>";

#[allow(clippy::expect_used)]
fn anchored(mails: &[String]) -> AnchoredThread {
    anchor_thread(
        &load(mails).expect("fixture parses as one thread"),
        ThreadOrigin::Stdin,
    )
}

fn comments_by<'a>(
    thread: &'a AnchoredThread,
    msgid: &str,
) -> Vec<&'a loreroll_core::model::AnchoredComment> {
    thread
        .comments
        .iter()
        .filter(|comment| comment.msgid.as_str() == msgid)
        .collect()
}

fn git_patch_1() -> String {
    text(&[
        "Sync symbolic refs before renaming the lockfile into place.",
        "",
        "Signed-off-by: Author <author@example.org>",
        "---",
        " refs/files-backend.c       | 12 +++++++++---",
        " t/t0600-reffiles-backend.sh |  8 ++++++++",
        " t/test-lib-functions.sh     |  4 ++++",
        " 3 files changed, 21 insertions(+), 3 deletions(-)",
        "",
        "diff --git a/refs/files-backend.c b/refs/files-backend.c",
        "index 1111111111..2222222222 100644",
        "--- a/refs/files-backend.c",
        "+++ b/refs/files-backend.c",
        "@@ -2087,7 +2087,7 @@ static int write_ref_to_lockfile(struct lock *lock)",
        " \tfd = get_lock_file_fd(&lock->lk);",
        " \tif (write_in_full(fd, buf, len) < 0 ||",
        " \t    write_in_full(fd, &term, 1) < 0 ||",
        "-\t    fsync_component(FSYNC_REF, get_lock_file_fd(&lock->lk)) < 0 ||",
        "+\t    fsync_component(FSYNC_REF, fd) < 0 ||",
        " \t    close_ref_gently(lock) < 0) {",
        " \t\tstrbuf_addf(err,",
        " \t\t\t    \"couldn't write '%s'\", get_lock_file_path(&lock->lk));",
        "@@ -2204,7 +2204,9 @@ static int create_symref_lock(struct lock *lock, const char *target)",
        " \t\treturn -1;",
        " \t}",
        " ",
        "-\tif (fprintf(get_lock_file_fp(&lock->lk), \"ref: %s\\n\", target) < 0) {",
        "+\tif (fprintf(get_lock_file_fp(&lock->lk), \"ref: %s\\n\", target) < 0 ||",
        "+\t    fflush(get_lock_file_fp(&lock->lk)) ||",
        "+\t    fsync_component(FSYNC_REF, get_lock_file_fd(&lock->lk)) < 0) {",
        " \t\tstrbuf_addf(err, \"unable to write to %s: %s\",",
        " \t\t\t     get_lock_file_path(&lock->lk), strerror(errno));",
        " \t\treturn -1;",
        "diff --git a/t/t0600-reffiles-backend.sh b/t/t0600-reffiles-backend.sh",
        "index 3333333333..4444444444 100644",
        "--- a/t/t0600-reffiles-backend.sh",
        "+++ b/t/t0600-reffiles-backend.sh",
        "@@ -590,3 +590,11 @@ test_expect_success 'existing test' '",
        " \ttest_line_count = 1 out",
        " '",
        " ",
        "+test_expect_success 'symref updates are synced' '",
        "+\ttest_when_finished \"rm -rf repo trace2.txt\" &&",
        "+\tgit init repo &&",
        "+\tGIT_TRACE2_EVENT=\"$(pwd)/trace2.txt\" \\",
        "+\t\tgit -C repo -c core.fsync=reference symbolic-ref HEAD refs/heads/other &&",
        "+\tcheck_fsync_events trace2.txt <<-EOF",
        "+\t\"name\":\"hardware-flush\",\"count\":1",
        "+\tEOF",
        "+'",
        "diff --git a/t/test-lib-functions.sh b/t/test-lib-functions.sh",
        "index 5555555555..6666666666 100644",
        "--- a/t/test-lib-functions.sh",
        "+++ b/t/test-lib-functions.sh",
        "@@ -2015,2 +2015,6 @@ test_trace2_data () {",
        " \tgrep -e 'data' \"$1\"",
        " }",
        "+test_trace2_counter () {",
        "+\tgrep -e '\"category\":\"'\"$1\"'\",\"name\":\"'\"$2\"'\",\"count\":'\"$3\"'}'",
        "+}",
        "+",
    ])
}

#[test]
fn git_whole_hunk_and_bare_tail_never_land_as_high_line() {
    let mails = vec![
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH] refs: sync symbolic refs before rename"),
                ("Date", "Fri, 04 Dec 2026 10:00:00 +0000"),
                ("Message-ID", "<git-p1@example.org>"),
            ],
            &git_patch_1(),
        ),
        // Case 1: whole hunk quoted ending in repeated `return -1;`
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 10:10:00 +0000"),
                ("Message-ID", "<git-r1@example.org>"),
                ("In-Reply-To", "<git-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "> --- a/refs/files-backend.c",
                "> +++ b/refs/files-backend.c",
                "> @@ -2204,7 +2204,9 @@ static int create_symref_lock(struct lock *lock, const char *target)",
                ">  \t\treturn -1;",
                ">  \t}",
                "> ",
                "> -\tif (fprintf(get_lock_file_fp(&lock->lk), \"ref: %s\\n\", target) < 0) {",
                "> +\tif (fprintf(get_lock_file_fp(&lock->lk), \"ref: %s\\n\", target) < 0 ||",
                "> +\t    fflush(get_lock_file_fp(&lock->lk)) ||",
                "> +\t    fsync_component(FSYNC_REF, get_lock_file_fd(&lock->lk)) < 0) {",
                ">  \t\tstrbuf_addf(err, \"unable to write to %s: %s\",",
                ">  \t\t\t     get_lock_file_path(&lock->lk), strerror(errno));",
                ">  \t\treturn -1;",
                "",
                "Flushing before fsync_component() makes sense here.",
            ]),
        ),
        // Case 2: entire 8-line hunk quoted ending in trailing context line
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 10:15:00 +0000"),
                ("Message-ID", "<git-r2@example.org>"),
                ("In-Reply-To", "<git-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "> diff --git a/refs/files-backend.c b/refs/files-backend.c",
                "> index 1111111111..2222222222 100644",
                "> --- a/refs/files-backend.c",
                "> +++ b/refs/files-backend.c",
                "> @@ -2087,7 +2087,7 @@ static int write_ref_to_lockfile(struct lock *lock)",
                ">  \tfd = get_lock_file_fd(&lock->lk);",
                ">  \tif (write_in_full(fd, buf, len) < 0 ||",
                ">  \t    write_in_full(fd, &term, 1) < 0 ||",
                "> -\t    fsync_component(FSYNC_REF, get_lock_file_fd(&lock->lk)) < 0 ||",
                "> +\t    fsync_component(FSYNC_REF, fd) < 0 ||",
                ">  \t    close_ref_gently(lock) < 0) {",
                ">  \t\tstrbuf_addf(err,",
                ">  \t\t\t    \"couldn't write '%s'\", get_lock_file_path(&lock->lk));",
                "",
                "Reusing the local fd variable reduces mental load.",
            ]),
        ),
        // Case 3: whole shell test hunk quoted ending in bare `'`
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 10:20:00 +0000"),
                ("Message-ID", "<git-r3@example.org>"),
                ("In-Reply-To", "<git-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "> +test_expect_success 'symref updates are synced' '",
                "> +\ttest_when_finished \"rm -rf repo trace2.txt\" &&",
                "> +\tgit init repo &&",
                "> +\tGIT_TRACE2_EVENT=\"$(pwd)/trace2.txt\" \\",
                "> +\t\tgit -C repo -c core.fsync=reference symbolic-ref HEAD refs/heads/other &&",
                "> +\tcheck_fsync_events trace2.txt <<-EOF",
                "> +\t\"name\":\"hardware-flush\",\"count\":1",
                "> +\tEOF",
                "> +'",
                "",
                "Can we avoid check_fsync_events() in favor of test_trace2_data()?",
            ]),
        ),
        // Case 4: short 3-line function quote ending in bare `}` (must not inherit High from middle line)
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 10:25:00 +0000"),
                ("Message-ID", "<git-r4@example.org>"),
                ("In-Reply-To", "<git-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "> +test_trace2_counter () {",
                "> +\tgrep -e '\"category\":\"'\"$1\"'\",\"name\":\"'\"$2\"'\",\"count\":'\"$3\"'}'",
                "> +}",
                "",
                "Matches the existing helper nicely.",
            ]),
        ),
        // Case 4b: short 2-line quote where line 1 is unique and last line is repeated `return -1;`
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 10:30:00 +0000"),
                ("Message-ID", "<git-r5@example.org>"),
                ("In-Reply-To", "<git-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                ">  \t\t\t     get_lock_file_path(&lock->lk), strerror(errno));",
                ">  \t\treturn -1;",
                "",
                "Should this return an error enum instead?",
            ]),
        ),
    ];

    let thread = anchored(&mails);
    let high_wrong: Vec<_> = thread
        .comments
        .iter()
        .filter(|comment| comment.anchor.confidence() == C::High)
        .collect();
    assert!(
        high_wrong.is_empty(),
        "none of these whole-hunk or ambiguous-tail comments may be High: {high_wrong:#?}"
    );

    // Cases 1 & 2: single-hunk whole-block quotes anchor to their exact hunk in refs/files-backend.c
    for (msgid, expected_hunk) in [("git-r1@example.org", 1_u32), ("git-r2@example.org", 0_u32)] {
        let cs = comments_by(&thread, msgid);
        assert_eq!(cs.len(), 1, "{msgid}");
        assert_eq!(
            cs[0].anchor.target(),
            &AnchorTarget::Hunk {
                series: 0,
                patch_no: 1,
                path: "refs/files-backend.c".to_string(),
                hunk: expected_hunk,
            },
            "{msgid}"
        );
        assert_eq!(cs[0].anchor.confidence(), C::Medium, "{msgid}");
        assert_eq!(cs[0].anchor.reason(), R::QuotedBlock, "{msgid}");
    }

    // Case 3: whole shell test hunk anchors to hunk 0 of t/t0600-reffiles-backend.sh
    let r3 = comments_by(&thread, "git-r3@example.org");
    assert_eq!(r3.len(), 1);
    assert_eq!(
        r3[0].anchor.target(),
        &AnchorTarget::Hunk {
            series: 0,
            patch_no: 1,
            path: "t/t0600-reffiles-backend.sh".to_string(),
            hunk: 0,
        }
    );
    assert_eq!(r3[0].anchor.confidence(), C::Medium);
    assert_eq!(r3[0].anchor.reason(), R::QuotedBlock);
    // Case 4 & 4b: short quotes whose last line is bare or repeated stay Medium, never High
    let r4 = comments_by(&thread, "git-r4@example.org");
    assert_eq!(r4.len(), 1);
    assert_eq!(r4[0].anchor.confidence(), C::Medium);
    assert_eq!(r4[0].anchor.reason(), R::ResolvedByContext);

    let r5 = comments_by(&thread, "git-r5@example.org");
    assert_eq!(r5.len(), 1);
    assert_eq!(r5[0].anchor.confidence(), C::Medium);
    assert_eq!(r5[0].anchor.reason(), R::ResolvedByContext);
}

fn qemu_patch() -> String {
    text(&[
        "Share synchronization state across VFIO PCI device instances.",
        "",
        "Data used by the sync handler is shared across all device instances,",
        "so it is kept on the device class structure as a shared field.",
        "This data is allocated on demand during migration initialization.",
        "Because derived classes inherit class fields as shallow copies,",
        "an extra level of pointer indirection is currently used.",
        "",
        "Enable the feature by default except for debugging scenarios.",
        "",
        "Signed-off-by: Author <author@example.org>",
        "---",
        " hw/vfio/migration.c | 6 ++++++",
        " hw/vfio/pci.c       | 2 ++",
        " 2 files changed, 8 insertions(+)",
        "",
        "diff --git a/hw/vfio/migration.c b/hw/vfio/migration.c",
        "index 1111111111..2222222222 100644",
        "--- a/hw/vfio/migration.c",
        "+++ b/hw/vfio/migration.c",
        "@@ -1060,2 +1060,8 @@ struct VFIOState {",
        "     bool running;",
        "+    unsigned int device_count;",
        "+    unsigned int thread_count;",
        "+    unsigned int p2p_done_count;",
        "+    QemuEvent p2p_all_done;",
        "+    QemuEvent final_transition_start;",
        "+    bool sync_enabled;",
        " };",
        "diff --git a/hw/vfio/pci.c b/hw/vfio/pci.c",
        "index 3333333333..4444444444 100644",
        "--- a/hw/vfio/pci.c",
        "+++ b/hw/vfio/pci.c",
        "@@ -3839,3 +3839,5 @@ static void vfio_pci_device_class_init(ObjectClass *klass)",
        "     DeviceClass *dc = DEVICE_CLASS(klass);",
        "+    /* Derived classes inherit this field as a copy */",
        "+    vpc->vm_state_change_sync = g_new0(VFIOVMStateChangeSync *, 1);",
        "     dc->desc = \"VFIO PCI base device\";",
    ])
}

#[allow(clippy::expect_used)]
#[test]
fn qemu_long_message_and_cross_file_quotes_fall_back_to_patch() {
    let mails = vec![
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH] vfio: share sync state across devices"),
                ("Date", "Fri, 23 Oct 2026 21:16:00 +0200"),
                ("Message-ID", "<qemu-p1@example.org>"),
            ],
            &qemu_patch(),
        ),
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] vfio: share sync state across devices",
                ),
                ("Date", "Wed, 02 Dec 2026 14:00:00 +0100"),
                ("Message-ID", "<qemu-r1@example.org>"),
                ("In-Reply-To", "<qemu-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Oct 23, 2026 at 09:16:00PM +0200, Author wrote:",
                // Case 5: entire multi-line commit message quoted before general review comment
                "> Data used by the sync handler is shared across all device instances,",
                "> so it is kept on the device class structure as a shared field.",
                "> This data is allocated on demand during migration initialization.",
                "> Because derived classes inherit class fields as shallow copies,",
                "> an extra level of pointer indirection is currently used.",
                ">",
                "> Enable the feature by default except for debugging scenarios.",
                "",
                "Looks good to me in general, but a few nitpicks inline. More below.",
                "",
                // Case 6: continuous quote crossing from hw/vfio/migration.c into hw/vfio/pci.c
                ">     bool running;",
                "> +    unsigned int device_count;",
                "> +    unsigned int thread_count;",
                "> +    unsigned int p2p_done_count;",
                "> +    QemuEvent p2p_all_done;",
                "> diff --git a/hw/vfio/pci.c b/hw/vfio/pci.c",
                "> --- a/hw/vfio/pci.c",
                "> +++ b/hw/vfio/pci.c",
                "> @@ -3839,3 +3839,5 @@ static void vfio_pci_device_class_init(ObjectClass *klass)",
                "> +    /* Derived classes inherit this field as a copy */",
                "> +    vpc->vm_state_change_sync = g_new0(VFIOVMStateChangeSync *, 1);",
                "",
                "Can we avoid this double pointer across both files?",
            ]),
        ),
        // Positive control: pinpoint single-line unique quote stays High
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] vfio: share sync state across devices",
                ),
                ("Date", "Wed, 02 Dec 2026 14:05:00 +0100"),
                ("Message-ID", "<qemu-r2@example.org>"),
                ("In-Reply-To", "<qemu-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Oct 23, 2026 at 09:16:00PM +0200, Author wrote:",
                "> +    vpc->vm_state_change_sync = g_new0(VFIOVMStateChangeSync *, 1);",
                "",
                "This single-line quote should remain a High anchor.",
            ]),
        ),
    ];

    let thread = anchored(&mails);
    let r1 = comments_by(&thread, "qemu-r1@example.org");
    assert_eq!(r1.len(), 2);
    for comment in &r1 {
        assert_eq!(
            comment.anchor.target(),
            &AnchorTarget::Patch {
                series: 0,
                patch_no: 1,
            },
            "long prose and cross-file quotes must fall back to Patch: {comment:#?}"
        );
        assert_eq!(comment.anchor.confidence(), C::Low);
        assert_eq!(comment.anchor.reason(), R::QuotedBlock);
    }

    let r2 = comments_by(&thread, "qemu-r2@example.org");
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].anchor.confidence(), C::High);
    assert_eq!(r2[0].anchor.reason(), R::UniqueQuote);
    let expected_id = thread.series[0].patches[0].files[1].hunks[0]
        .lines
        .iter()
        .find(|line| {
            line.kind == LineKind::Added && line.text.contains("vpc->vm_state_change_sync = g_new0")
        })
        .expect("double pointer line exists")
        .id;
    assert_eq!(
        r2[0].anchor.target(),
        &AnchorTarget::Line {
            series: 0,
            patch_no: 1,
            path: "hw/vfio/pci.c".to_string(),
            line: expected_id,
        }
    );

    // 4-line hunk quoted in full falls back to File even though unsplit length == 4.
    let whole_small_hunk = vec![
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH] vfio: share sync state across devices"),
                ("Date", "Fri, 23 Oct 2026 21:16:00 +0200"),
                ("Message-ID", "<qemu-small-p1@example.org>"),
            ],
            &qemu_patch(),
        ),
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] vfio: share sync state across devices",
                ),
                ("Date", "Wed, 02 Dec 2026 14:10:00 +0100"),
                ("Message-ID", "<qemu-small-r1@example.org>"),
                ("In-Reply-To", "<qemu-small-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Oct 23, 2026 at 09:16:00PM +0200, Author wrote:",
                ">     DeviceClass *dc = DEVICE_CLASS(klass);",
                "> +    /* Derived classes inherit this field as a copy */",
                "> +    vpc->vm_state_change_sync = g_new0(VFIOVMStateChangeSync *, 1);",
                ">     dc->desc = \"VFIO PCI base device\";",
                "",
                "Whole hunk looks good.",
            ]),
        ),
        // 2-line quote whose last line itself is unique stays High.
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] vfio: share sync state across devices",
                ),
                ("Date", "Wed, 02 Dec 2026 14:12:00 +0100"),
                ("Message-ID", "<qemu-small-r2@example.org>"),
                ("In-Reply-To", "<qemu-small-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Oct 23, 2026 at 09:16:00PM +0200, Author wrote:",
                "> +    /* Derived classes inherit this field as a copy */",
                "> +    vpc->vm_state_change_sync = g_new0(VFIOVMStateChangeSync *, 1);",
                "",
                "Avoid the extra pointer level here.",
            ]),
        ),
    ];
    let small_thread = anchored(&whole_small_hunk);
    let small_r1 = comments_by(&small_thread, "qemu-small-r1@example.org");
    assert_eq!(small_r1.len(), 1);
    assert_eq!(
        small_r1[0].anchor.target(),
        &AnchorTarget::Hunk {
            series: 0,
            patch_no: 1,
            path: "hw/vfio/pci.c".to_string(),
            hunk: 0,
        }
    );
    assert_eq!(small_r1[0].anchor.confidence(), C::Medium);
    assert_eq!(small_r1[0].anchor.reason(), R::QuotedBlock);

    let small_r2 = comments_by(&small_thread, "qemu-small-r2@example.org");
    assert_eq!(small_r2.len(), 1);
    assert_eq!(small_r2[0].anchor.confidence(), C::High);
    assert_eq!(small_r2[0].anchor.reason(), R::UniqueQuote);
}

#[test]
fn attributions_above_quotes_are_stripped_while_plain_prose_stays() {
    let mails = vec![
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH] refs: sync symbolic refs before rename"),
                ("Date", "Fri, 04 Dec 2026 10:00:00 +0000"),
                ("Message-ID", "<attr-p1@example.org>"),
            ],
            &git_patch_1(),
        ),
        // Gnus `... writes:` with one blank line before the quote (Git real sample)
        mail(
            &[
                ("From", MAINTAINER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 11:00:00 +0000"),
                ("Message-ID", "<attr-gnus@example.org>"),
                ("In-Reply-To", "<attr-p1@example.org>"),
            ],
            &text(&[
                "Author <author@example.org> writes:",
                "",
                "> +    fflush(get_lock_file_fp(&lock->lk)) ||",
                "",
                "Flushing here is required.",
            ]),
        ),
        // Folded 2-line and 3-line attributions directly above quotes
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 11:05:00 +0000"),
                ("Message-ID", "<attr-folded@example.org>"),
                ("In-Reply-To", "<attr-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000,",
                "Author <author@example.org> wrote:",
                "> +\t    fsync_component(FSYNC_REF, fd) < 0 ||",
                "Looks good.",
                "",
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000,",
                "Author <author@example.org>",
                "wrote:",
                "",
                "> +test_trace2_counter () {",
                "Nice helper name.",
            ]),
        ),
        // Attribution-shaped prose NOT followed by a quote must be preserved
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 11:10:00 +0000"),
                ("Message-ID", "<attr-plain@example.org>"),
                ("In-Reply-To", "<attr-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "",
                "I did not quote the patch, just noting the earlier message.",
            ]),
        ),
        // Two blank lines before a quote exceed the adjacency gap, so prose stays intact
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 11:12:00 +0000"),
                ("Message-ID", "<attr-gap@example.org>"),
                ("In-Reply-To", "<attr-p1@example.org>"),
            ],
            &text(&[
                "Author <author@example.org> writes:",
                "",
                "",
                "> +    fflush(get_lock_file_fp(&lock->lk)) ||",
                "Looks right.",
            ]),
        ),
        // Reviewer's own sentence ending in `wrote:` above a quote must stay intact
        mail(
            &[
                ("From", REVIEWER),
                (
                    "Subject",
                    "Re: [PATCH] refs: sync symbolic refs before rename",
                ),
                ("Date", "Fri, 04 Dec 2026 11:14:00 +0000"),
                ("Message-ID", "<attr-prose@example.org>"),
                ("In-Reply-To", "<attr-p1@example.org>"),
            ],
            &text(&[
                "In v2 I wrote:",
                "> +    fflush(get_lock_file_fp(&lock->lk)) ||",
                "That comment still stands.",
            ]),
        ),
    ];

    let thread = anchored(&mails);

    let gnus = comments_by(&thread, "attr-gnus@example.org");
    assert_eq!(
        gnus.len(),
        1,
        "attribution must not leak as comment: {gnus:#?}"
    );
    assert_eq!(gnus[0].text, "Flushing here is required.");

    let folded = comments_by(&thread, "attr-folded@example.org");
    assert_eq!(
        folded.len(),
        2,
        "folded attributions must not leak as comments: {folded:#?}"
    );
    assert_eq!(folded[0].text, "Looks good.");
    assert_eq!(folded[1].text, "Nice helper name.");

    let plain = comments_by(&thread, "attr-plain@example.org");
    assert_eq!(plain.len(), 1);
    assert!(
        plain[0].text.contains("Author wrote:"),
        "plain sentence with no quote block below must stay: {:?}",
        plain[0].text
    );

    let gap = comments_by(&thread, "attr-gap@example.org");
    assert_eq!(gap.len(), 2);
    assert_eq!(gap[0].text, "Author <author@example.org> writes:");
    assert_eq!(gap[1].text, "Looks right.");

    let prose = comments_by(&thread, "attr-prose@example.org");
    assert_eq!(prose.len(), 2);
    assert_eq!(prose[0].text, "In v2 I wrote:");
    assert_eq!(prose[1].text, "That comment still stands.");
}

#[test]
fn cross_posted_duplicate_message_ids_anchor_once() {
    let cover = |footer: &str| {
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH 0/1] arm64: dts: add audio node"),
                ("Date", "Thu, 25 Apr 2024 11:34:40 -0400"),
                ("Message-ID", "<dts-cover@example.org>"),
            ],
            &format!("Add the audio device tree node.{footer}"),
        )
    };
    let patch = |footer: &str| {
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH 1/1] arm64: dts: add audio node"),
                ("Date", "Thu, 25 Apr 2024 11:34:41 -0400"),
                ("Message-ID", "<dts-p1@example.org>"),
                ("In-Reply-To", "<dts-cover@example.org>"),
            ],
            &format!(
                "{}{footer}",
                text(&[
                    "Add audio node.",
                    "",
                    "Signed-off-by: Author <author@example.org>",
                    "---",
                    "diff --git a/board.dts b/board.dts",
                    "--- a/board.dts",
                    "+++ b/board.dts",
                    "@@ -1,2 +1,3 @@",
                    " / {",
                    "+\taudio {};",
                    " };",
                ])
            ),
        )
    };
    let applied = |footer: &str| {
        mail(
            &[
                ("From", MAINTAINER),
                ("Subject", "Re: [PATCH 0/1] arm64: dts: add audio node"),
                ("Date", "Mon, 03 Jun 2024 21:00:00 +0800"),
                ("Message-ID", "<dts-applied@example.org>"),
                ("In-Reply-To", "<dts-cover@example.org>"),
            ],
            &format!(
                "{}{footer}",
                text(&[
                    "On Thu, Apr 25, 2024 at 11:34:40AM -0400, Author wrote:",
                    "> Add the audio device tree node.",
                    "",
                    "Applied, thanks!",
                ])
            ),
        )
    };
    let list_footer =
        "\n_______________________________________________\nlist mailing list\nlist@example.org\n";

    // Same thread cross-posted to two lists in one public-inbox `all` mbox.
    let mails = vec![
        cover(""),
        patch(""),
        applied(""),
        cover(list_footer),
        patch(list_footer),
        applied(list_footer),
    ];

    let thread = anchored(&mails);
    assert_eq!(thread.series.len(), 1);
    assert_eq!(thread.series[0].patches.len(), 1);
    assert_eq!(
        thread.comments.len(),
        1,
        "cross-posted duplicate mail must anchor once: {:#?}",
        thread.comments
    );
    assert_eq!(thread.comments[0].text, "Applied, thanks!");
}

#[test]
fn multi_hunk_block_falls_back_to_file_and_does_not_pollute_cursor() {
    // Two hunks in one file both contain the exact same repeated `return -1;` line.
    let patch = text(&[
        "Update both error paths.",
        "",
        "Signed-off-by: Author <author@example.org>",
        "---",
        "diff --git a/backend.c b/backend.c",
        "--- a/backend.c",
        "+++ b/backend.c",
        "@@ -10,4 +10,5 @@ static int first_path(void)",
        " \talpha_step_one();",
        "+\talpha_step_two();",
        " \talpha_cleanup();",
        " \treturn -1;",
        "@@ -40,4 +41,5 @@ static int second_path(void)",
        " \tbeta_step_one();",
        "+\tbeta_step_two();",
        " \tbeta_cleanup();",
        " \treturn -1;",
    ]);
    let mails = vec![
        mail(
            &[
                ("From", AUTHOR),
                ("Subject", "[PATCH] backend: update both error paths"),
                ("Date", "Fri, 04 Dec 2026 10:00:00 +0000"),
                ("Message-ID", "<cur-p1@example.org>"),
            ],
            &patch,
        ),
        // Comment 1 spans BOTH hunks -> falls back to File (not Hunk) and must NOT set cursor.
        // Comment 2 quotes repeated `return -1;` alone -> must stay File/SameFileAmbiguity,
        // never pulled into hunk 1 by Comment 1's invisible tail line.
        mail(
            &[
                ("From", REVIEWER),
                ("Subject", "Re: [PATCH] backend: update both error paths"),
                ("Date", "Fri, 04 Dec 2026 10:10:00 +0000"),
                ("Message-ID", "<cur-r1@example.org>"),
                ("In-Reply-To", "<cur-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                ">  \talpha_step_one();",
                "> +\talpha_step_two();",
                ">  \talpha_cleanup();",
                ">  \tbeta_step_one();",
                "> +\tbeta_step_two();",
                ">  \tbeta_cleanup();",
                "",
                "Both paths duplicate the same cleanup logic.",
                "",
                ">  \treturn -1;",
                "",
                "Should this return an errno instead?",
            ]),
        ),
        // Positive contrast: Comment 1 uniquely matches Hunk 0 -> lands on Hunk 0 and advances
        // cursor to Hunk 0, so Comment 2 (`return -1;`) resolves to Hunk 0 by context.
        mail(
            &[
                ("From", REVIEWER),
                ("Subject", "Re: [PATCH] backend: update both error paths"),
                ("Date", "Fri, 04 Dec 2026 10:20:00 +0000"),
                ("Message-ID", "<cur-r2@example.org>"),
                ("In-Reply-To", "<cur-p1@example.org>"),
            ],
            &text(&[
                "On Fri, Dec 04, 2026 at 10:00:00AM +0000, Author wrote:",
                "> @@ -10,4 +10,5 @@ static int first_path(void)",
                ">  \talpha_step_one();",
                "> +\talpha_step_two();",
                ">  \talpha_cleanup();",
                ">  \treturn -1;",
                "",
                "First path looks fine overall.",
                "",
                ">  \treturn -1;",
                "",
                "Though this return code could be more specific.",
            ]),
        ),
    ];

    let thread = anchored(&mails);

    let r1 = comments_by(&thread, "cur-r1@example.org");
    assert_eq!(r1.len(), 2);
    assert_eq!(
        r1[0].anchor.target(),
        &AnchorTarget::File {
            series: 0,
            patch_no: 1,
            path: "backend.c".to_string(),
        }
    );
    assert_eq!(r1[0].anchor.confidence(), C::Medium);
    assert_eq!(r1[0].anchor.reason(), R::QuotedBlock);
    assert_eq!(
        r1[1].anchor.target(),
        &AnchorTarget::File {
            series: 0,
            patch_no: 1,
            path: "backend.c".to_string(),
        },
        "ambiguous multi-hunk fallback must not advance cursor to settle later repeated line"
    );
    assert_eq!(r1[1].anchor.confidence(), C::Medium);
    assert_eq!(r1[1].anchor.reason(), R::SameFileAmbiguity);

    let r2 = comments_by(&thread, "cur-r2@example.org");
    assert_eq!(r2.len(), 2);
    assert_eq!(
        r2[0].anchor.target(),
        &AnchorTarget::Hunk {
            series: 0,
            patch_no: 1,
            path: "backend.c".to_string(),
            hunk: 0,
        }
    );
    assert_eq!(r2[0].anchor.confidence(), C::Medium);
    assert_eq!(r2[0].anchor.reason(), R::QuotedBlock);
    let hunk0_return = thread.series[0].patches[0].files[0].hunks[0]
        .lines
        .last()
        .map(|line| line.id);
    assert_eq!(
        r2[1].anchor.target(),
        &AnchorTarget::Line {
            series: 0,
            patch_no: 1,
            path: "backend.c".to_string(),
            line: hunk0_return.unwrap_or(loreroll_core::model::DiffLineId::FIRST),
        }
    );
    assert_eq!(r2[1].anchor.confidence(), C::Medium);
    assert_eq!(r2[1].anchor.reason(), R::ResolvedByContext);
}
