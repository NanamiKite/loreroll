//! `b4 trailers -u` on a thread loreroll holds: what b4 lists when it is stopped short of
//! adding anything, and what it adds once it is let to. The real `b4` runs, offline, on the
//! mailbox the cache hands it; the archive is one on this machine.

#[path = "common/archive.rs"]
mod archive;
#[allow(dead_code)]
mod common;
#[path = "common/repo.rs"]
mod repo;

use std::io::Write;
use std::process::Command;

use archive::Reply;
use common::{mail, mbox, text};
use loreroll_core::Error;
use loreroll_core::b4::{Collected, Refusal};
use loreroll_core::git::TRACKING;
use loreroll_core::local;
use loreroll_core::lore::{Cache, LoreClient, Revalidate, load};
use loreroll_core::model::{LoreLocator, MsgId, ThreadOrigin};
use loreroll_core::review;
use loreroll_core::store::Store;
use repo::Repo;
use tempfile::TempDir;

const PATCH: &str = "p1@example.org";
const REVIEWED: &str = "Reviewed-by: Rev <rev@example.org>";
const BEFORE: &str = "\treturn 0;\n}\n";
const AFTER: &str = "\tint ret = frob_enable(f);\n\tif (ret)\n\t\treturn ret;\n\treturn 0;\n}\n";

/// The cover letter as b4 leaves it once v1 was sent: working towards v2, and remembering
/// that v1 went out under the patch's Message-ID, `patch`.
fn cover_sent(patch: &str) -> String {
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
    \"history\": {{\"v1\": [\"{patch}\"]}}
  }}
}}
"
    )
}

/// The thread of v1: the patch under the Message-ID `patch`, and a reply whose last line is
/// `last`.
fn thread(patch: &str, last: &str) -> Vec<u8> {
    mbox(&[
        mail(
            &[
                ("From", "Dev <dev@example.org>"),
                ("Subject", "[PATCH] probe: check the return value"),
                ("Date", "Thu, 01 Jan 1970 00:02:03 +0000"),
                ("Message-ID", &format!("<{patch}>")),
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
                ("In-Reply-To", &format!("<{patch}>")),
            ],
            &format!(
                "On Thu, Jan 01, 1970 at 12:02:03AM, Dev wrote:\n> +\tif (ret)\nPlease check the return value.\n\n{last}\n"
            ),
        ),
    ])
    .into_bytes()
}

/// Whether `program` runs here.
#[allow(clippy::expect_used)]
fn has(program: &[&str]) -> bool {
    let [name, args @ ..] = program else {
        return false;
    };
    Command::new(name)
        .args(args)
        .output()
        .expect("the program is looked for")
        .status
        .success()
}

/// A repository with the series on `b4/probe`, the patch as the mail has it, and the thread
/// of v1 read into a cache from an archive on this machine. `b4/probe` is left checked out:
/// the work tree the person rerolls in has it so.
struct Held {
    repo: Repo,
    /// The Message-ID the patch went out under.
    patch: String,
    /// The directory of the cache and of its state file.
    kept: TempDir,
    base: String,
}

#[allow(clippy::expect_used)]
fn held(patch: &str, last: &str) -> Held {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder
        .write_all(&thread(patch, last))
        .expect("memory takes the thread");
    let body = encoder.finish().expect("memory takes the thread");
    let (_, base) = archive::start(Reply::Thread {
        body,
        etag: Some("\"v1\""),
        last_modified: None,
        conditional: true,
    });

    let repo = Repo::new();
    repo.write("a.c", BEFORE);
    repo.git(&["add", "."]);
    repo.commit("base: start");
    repo.git(&["checkout", "-q", "-b", "b4/probe"]);
    repo.commit(&cover_sent(patch));
    repo.write("a.c", AFTER);
    repo.commit("probe: check the return value");

    let held = Held {
        repo,
        patch: patch.to_string(),
        kept: tempfile::tempdir().expect("a cache directory"),
        base,
    };
    load(
        &LoreClient::new(),
        &ThreadOrigin::Lore(held.where_at()),
        Some(&held.cache()),
        Revalidate::Always,
        &mut |_| {},
    )
    .expect("the thread is read");
    held
}

impl Held {
    /// The series as loreroll finds it on the branch.
    #[allow(clippy::expect_used)]
    fn series(&self) -> local::Series {
        local::find(&self.repo.opened())
            .expect("the repository is read")
            .series
            .remove(0)
    }

    /// Where the archive keeps the thread of v1.
    fn where_at(&self) -> LoreLocator {
        LoreLocator {
            base_url: self.base.clone(),
            inbox: String::from("all"),
            msgid: MsgId::new(self.patch.as_str()),
        }
    }

    /// The cache the thread was read into.
    #[allow(clippy::expect_used)]
    fn cache(&self) -> Cache {
        Cache::new(
            self.kept.path(),
            Store::open(self.kept.path()).expect("a state file"),
        )
    }

    /// What the last commit of the series says.
    fn said_of_the_patch(&self) -> String {
        self.repo.git(&["log", "-1", "--format=%B", "b4/probe"])
    }
}

#[test]
fn b4_lists_the_trailers_and_adds_none_until_it_is_let_to() {
    if !has(&["b4", "--version"]) || !has(&["git", "filter-repo", "--version"]) {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let held = held(PATCH, REVIEWED);
    let git = held.repo.opened();
    let series = held.series();
    assert_eq!(series.worktree.as_deref(), Some(held.repo.path()));
    assert!(!series.dirty);
    let where_at = held.where_at();
    let mailbox = review::mailbox(&held.cache(), &where_at).expect("the cache holds the thread");

    // Stopped short, b4 says what it would add, and adds nothing.
    let Collected::WouldAdd { listed, apply } =
        review::trailers(&series, &mailbox, &git, false).expect("b4 looked")
    else {
        panic!("b4 found no trailer");
    };
    assert!(
        listed.contains("probe: check the return value")
            && listed.contains(&format!("+ {REVIEWED}")),
        "{listed}"
    );
    assert!(
        !listed.contains("OFFLINE") && !listed.contains("Exiting"),
        "{listed}"
    );
    assert!(
        !held.said_of_the_patch().contains(REVIEWED),
        "the patch is as it was"
    );
    // What is offered adds them from the mailbox that was written, in the work tree the
    // branch is checked out in, and asks to be confirmed.
    assert!(apply.needs_confirm());
    assert_eq!(apply.steps[0].cwd, held.repo.path());
    assert!(
        apply.steps[0]
            .argv
            .contains(&mailbox.path().display().to_string())
    );

    // Let to, it adds them to the patch.
    let done = review::trailers(&series, &mailbox, &git, true).expect("b4 updated");
    assert!(
        matches!(&done, Collected::Done(said) if said.contains("Trailers updated.")),
        "{done:?}"
    );
    let patch = held.said_of_the_patch();
    assert!(patch.contains(REVIEWED), "{patch}");
}

#[test]
fn a_review_that_collected_no_trailer_adds_none() {
    if !has(&["b4", "--version"]) {
        eprintln!("b4 is not installed here: nothing to ask of it");
        return;
    }
    let held = held(PATCH, "Please check the return value here too.");
    let git = held.repo.opened();
    let series = held.series();
    let where_at = held.where_at();
    let mailbox = review::mailbox(&held.cache(), &where_at).expect("the cache holds the thread");

    assert!(matches!(
        review::trailers(&series, &mailbox, &git, false),
        Ok(Collected::NothingToAdd)
    ));
    assert!(!held.said_of_the_patch().contains("Reviewed-by"));
}

#[test]
fn a_branch_no_work_tree_has_or_whose_work_tree_is_dirty_is_refused_before_b4_is_run() {
    let held = held(PATCH, REVIEWED);
    let where_at = held.where_at();
    let mailbox = review::mailbox(&held.cache(), &where_at).expect("the cache holds the thread");
    let msgid = MsgId::new(PATCH);
    let git = held.repo.opened();

    // b4 rewrites commits only in a work tree without changes not committed.
    held.repo.write("a.c", "\treturn 1;\n}\n");
    assert!(matches!(
        held.series().trailers(&msgid, mailbox.path()),
        Err(Refusal::Dirty)
    ));
    assert!(matches!(
        review::trailers(&held.series(), &mailbox, &git, false),
        Err(Error::Branch { ref message, .. }) if message
            == "`b4` works on a branch only in a work tree without uncommitted changes"
    ));

    // It works on the branch where it is checked out.
    held.repo.write("a.c", AFTER);
    held.repo.git(&["checkout", "-q", "main"]);
    let series = held.series();
    assert_eq!(series.worktree, None);
    assert_eq!(
        series
            .trailers(&msgid, mailbox.path())
            .expect_err("no work tree has the branch")
            .to_string(),
        "is checked out in no work tree, and `b4 trailers` works on the branch where it is \
         checked out"
    );
}

#[test]
fn a_thread_the_cache_does_not_hold_whole_is_written_out_for_no_one() {
    let held = held(PATCH, REVIEWED);
    let cache = held.cache();
    let where_at = held.where_at();

    // A thread nothing was read of.
    let elsewhere = LoreLocator {
        msgid: MsgId::new("elsewhere@example.org"),
        ..where_at.clone()
    };
    assert!(matches!(
        review::mailbox(&cache, &elsewhere),
        Err(Error::Uncached { .. })
    ));

    let mailbox = review::mailbox(&cache, &where_at).expect("the thread was read in");
    let mail = std::fs::read(mailbox.path()).expect("the mailbox is written out");
    assert!(mail.windows(PATCH.len()).any(|at| at == PATCH.as_bytes()));

    // A copy damaged after it was kept is no copy.
    let copies = cache.root().join("mbox");
    let copy = std::fs::read_dir(&copies)
        .expect("the cache has its copies")
        .next()
        .expect("one thread was kept")
        .expect("it is named");
    std::fs::write(copy.path(), b"not a mailbox").expect("the copy is damaged");
    assert!(matches!(
        review::mailbox(&cache, &where_at),
        Err(Error::Uncached { .. })
    ));
}

#[test]
fn a_room_taken_away_stays_taken() {
    let held = held(PATCH, REVIEWED);
    let room = review::Mailbox::room(&held.where_at()).expect("a room");
    room.fill(&held.cache())
        .expect("the mail is written into the room");
    assert!(room.path().is_file());

    // The session ends while b4 may still be reading: what was written goes with the room,
    // and a mail that comes late finds no room.
    room.remove();
    assert!(!room.path().exists());
    assert!(room.fill(&held.cache()).is_err());
    assert!(
        !room.path().parent().is_some_and(|room| room.exists()),
        "nothing is written into a room taken away"
    );
}

#[test]
fn a_message_id_starting_with_a_dash_is_given_to_b4_as_what_it_is() {
    if !has(&["b4", "--version"]) || !has(&["git", "filter-repo", "--version"]) {
        eprintln!("b4 or git-filter-repo is not installed here: nothing to ask of it");
        return;
    }
    let held = held("-p1@example.org", REVIEWED);
    let git = held.repo.opened();
    let series = held.series();
    let where_at = held.where_at();
    let mailbox = review::mailbox(&held.cache(), &where_at).expect("the cache holds the thread");

    // b4 would take a Message-ID that starts with a dash for an option of its own.
    let listed = review::trailers(&series, &mailbox, &git, false).expect("b4 looked");
    assert!(
        matches!(&listed, Collected::WouldAdd { listed, .. } if listed.contains(&format!("+ {REVIEWED}"))),
        "{listed:?}"
    );

    let done = review::trailers(&series, &mailbox, &git, true).expect("b4 updated");
    assert!(
        matches!(&done, Collected::Done(said) if said.contains("Trailers updated.")),
        "{done:?}"
    );
    assert!(held.said_of_the_patch().contains(REVIEWED));
}
