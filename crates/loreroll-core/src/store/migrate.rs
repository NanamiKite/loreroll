//! Schema definition and idempotent layout migrations for the local SQLite state file.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use super::refused;
use crate::Error;
/// The layout of the file, as `PRAGMA user_version` keeps it.
/// - v1: initial tables.
/// - v2: `thread.parse_sha256`.
/// - v3: per-comment `checked(series, version, comment_key, msgid)` with read-only fallback
///   table `checked_legacy(series, version, msgid)` for pre-v3 whole-mail ticks.
const LAYOUT: i64 = 3;

/// The tables of the file, as [`LAYOUT`] lays them out.
const TABLES: &str = "
CREATE TABLE IF NOT EXISTS thread (
    key TEXT PRIMARY KEY,
    base_url TEXT NOT NULL,
    inbox TEXT NOT NULL,
    root_msgid TEXT NOT NULL,
    etag TEXT,
    last_modified TEXT,
    fetched_at INTEGER NOT NULL,
    blob_sha256 TEXT NOT NULL,
    parsed_sha256 TEXT,
    parsed_engine_revision INTEGER,
    parsed_schema_version INTEGER,
    parse_sha256 TEXT
);
CREATE TABLE IF NOT EXISTS msgid (
    base_url TEXT NOT NULL,
    inbox TEXT NOT NULL,
    msgid TEXT NOT NULL,
    key TEXT NOT NULL,
    PRIMARY KEY (base_url, inbox, msgid)
);
CREATE TABLE IF NOT EXISTS checked (
    series TEXT NOT NULL,
    version INTEGER NOT NULL,
    comment_key TEXT NOT NULL,
    msgid TEXT NOT NULL,
    PRIMARY KEY (series, version, comment_key)
);
CREATE INDEX IF NOT EXISTS checked_msgid ON checked (series, version, msgid);
CREATE TABLE IF NOT EXISTS checked_legacy (
    series TEXT NOT NULL,
    version INTEGER NOT NULL,
    msgid TEXT NOT NULL,
    PRIMARY KEY (series, version, msgid)
);
CREATE TABLE IF NOT EXISTS pause (
    base_url TEXT PRIMARY KEY,
    status INTEGER NOT NULL,
    until INTEGER NOT NULL
);
";
/// Ensures `connection` is laid out at [`LAYOUT`], migrating older or partially-initialized
/// layouts in a single immediate transaction and refusing files written by newer builds.
pub(super) fn ensure_layout(connection: &mut Connection, path: &Path) -> Result<(), Error> {
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| refused(path, &error.to_string()))?;
    if version > LAYOUT {
        return Err(unknown(path, version));
    }
    // The tables are made only where there are none, and the version was once written
    // right after them: a file with a `thread` from before `parse_sha256` was known came
    // to say it is laid out, and has it not. The schema is checked, then, whatever the
    // version says.
    let laid_out = version == LAYOUT
        && has_column(connection, "thread", "parse_sha256")
            .map_err(|error| refused(path, &error.to_string()))?
        && has_column(connection, "checked", "comment_key")
            .map_err(|error| refused(path, &error.to_string()))?
        && table_exists(connection, "checked_legacy")
            .map_err(|error| refused(path, &error.to_string()))?;
    if !laid_out {
        lay_out(connection, path)?;
    }
    Ok(())
}
/// Lays the file out as [`LAYOUT`] does, from whatever there is of it, in one transaction: a
/// process cut off halfway would leave a file of neither layout, to be opened by none. The
/// turn is taken first, and the version read again within it: another process may have laid
/// the file out while this one waited for the turn. What is there is looked at, not told of by
/// the version alone: the tables are made only where there are none, and the column only
/// where `table_info` says it is missing, for a second adding fails. The version is written
/// last, of a file that is laid out.
fn lay_out(connection: &mut Connection, path: &Path) -> Result<(), Error> {
    let sqlite = |error: rusqlite::Error| refused(path, &error.to_string());
    let work = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite)?;
    let version: i64 = work
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(sqlite)?;
    // Laid out by a loreroll newer than this one in the meantime: left to it, as such a file
    // found at the start is.
    if version > LAYOUT {
        return Err(unknown(path, version));
    }
    // Preserve pre-v3 whole-mail ticks under `checked_legacy` before creating the new
    // `checked(series, version, comment_key, msgid)` table.
    if table_exists(&work, "checked").map_err(sqlite)?
        && !has_column(&work, "checked", "comment_key").map_err(sqlite)?
    {
        if table_exists(&work, "checked_legacy").map_err(sqlite)? {
            work.execute_batch(
                "INSERT OR IGNORE INTO checked_legacy (series, version, msgid)
                 SELECT series, version, msgid FROM checked;
                 DROP TABLE checked;",
            )
            .map_err(sqlite)?;
        } else {
            work.execute_batch("ALTER TABLE checked RENAME TO checked_legacy;")
                .map_err(sqlite)?;
        }
    }
    work.execute_batch(TABLES).map_err(sqlite)?;
    if !has_column(&work, "thread", "parse_sha256").map_err(sqlite)? {
        work.execute_batch("ALTER TABLE thread ADD COLUMN parse_sha256 TEXT")
            .map_err(sqlite)?;
    }
    work.pragma_update(None, "user_version", LAYOUT)
        .map_err(sqlite)?;
    work.commit().map_err(sqlite)
}

/// Whether `table` exists in `sqlite_master`.
fn table_exists(connection: &Connection, table: &str) -> rusqlite::Result<bool> {
    Ok(connection
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [table],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false))
}

/// Whether `table` has the column `column`: a table that is not there has none.
fn has_column(connection: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let pragma = format!("PRAGMA table_info({table})");
    let mut query = connection.prepare(&pragma)?;
    let names = query.query_map([], |row| row.get::<_, String>(1))?;
    let names = names.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|name| name.as_str() == column))
}

/// The refusal of a file laid out by a loreroll newer than this one. It is left as it is.
fn unknown(path: &Path, layout: i64) -> Error {
    refused(
        path,
        &format!("it is laid out as {layout}, and this loreroll knows no later than {LAYOUT}"),
    )
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use rusqlite::params;

    use super::*;
    use crate::model::{CommentKey, MsgId};
    use crate::store::{FILE, Parsed, Store};
    use crate::{ENGINE_REVISION, SCHEMA_VERSION};

    fn opened() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("a state directory");
        let store = Store::open(dir.path()).expect("the state file opens");
        (dir, store)
    }

    const KEY: &str = "0123456789abcdef0123456789abcdef";
    /// The tables as layout v1 made them: `thread` without `parse_sha256`, and legacy
    /// `checked(series, version, msgid)` without `comment_key` or `checked_legacy`.
    fn tables_v1() -> &'static str {
        "
CREATE TABLE IF NOT EXISTS thread (
    key TEXT PRIMARY KEY,
    base_url TEXT NOT NULL,
    inbox TEXT NOT NULL,
    root_msgid TEXT NOT NULL,
    etag TEXT,
    last_modified TEXT,
    fetched_at INTEGER NOT NULL,
    blob_sha256 TEXT NOT NULL,
    parsed_sha256 TEXT,
    parsed_engine_revision INTEGER,
    parsed_schema_version INTEGER
);
CREATE TABLE IF NOT EXISTS msgid (
    base_url TEXT NOT NULL,
    inbox TEXT NOT NULL,
    msgid TEXT NOT NULL,
    key TEXT NOT NULL,
    PRIMARY KEY (base_url, inbox, msgid)
);
CREATE TABLE IF NOT EXISTS checked (
    series TEXT NOT NULL,
    version INTEGER NOT NULL,
    msgid TEXT NOT NULL,
    PRIMARY KEY (series, version, msgid)
);
CREATE TABLE IF NOT EXISTS pause (
    base_url TEXT PRIMARY KEY,
    status INTEGER NOT NULL,
    until INTEGER NOT NULL
);
"
    }

    /// The tables as layout v2 made them: `thread` has `parse_sha256`, while `checked` is still
    /// keyed by `(series, version, msgid)`.
    fn tables_v2() -> String {
        tables_v1().replace(
            "    parsed_schema_version INTEGER\n",
            "    parsed_schema_version INTEGER,\n    parse_sha256 TEXT\n",
        )
    }

    /// What the file says of its layout, and whether `thread.parse_sha256` and
    /// `checked.comment_key` exist: asked of the file itself, not of what opens it.
    fn said_of(path: &Path) -> (i64, bool, bool) {
        let file = Connection::open(path).expect("the file opens");
        let layout = file
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("the layout is read");
        (
            layout,
            has_column(&file, "thread", "parse_sha256").expect("thread columns"),
            has_column(&file, "checked", "comment_key").expect("checked columns"),
        )
    }
    #[test]
    fn a_file_laid_out_by_a_newer_loreroll_is_not_opened() {
        let (dir, _store) = opened();
        Connection::open(dir.path().join(FILE))
            .expect("the file opens")
            .pragma_update(None, "user_version", LAYOUT + 1)
            .expect("the layout is changed");

        let refused = Store::open(dir.path()).expect_err("the layout is not known here");

        assert!(matches!(&refused, Error::State { .. }), "{refused}");
    }

    #[test]
    fn a_file_of_the_layout_before_opens_with_its_ticks_and_says_of_no_parse() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        // As the layout before made it: the same tables, saying of a kept parse only which
        // mail it was made of.
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(tables_v1()).expect("the tables are made");
        old.execute(
            "INSERT INTO thread (key, base_url, inbox, root_msgid, fetched_at, blob_sha256,
                                 parsed_sha256, parsed_engine_revision,
                                 parsed_schema_version)
             VALUES (?1, 'https://lore.kernel.org', 'all', 'p1@example.org', 7, 'abc', 'abc',
                     ?2, ?3)",
            params![KEY, ENGINE_REVISION, SCHEMA_VERSION],
        )
        .expect("a thread is kept as it was");
        old.execute(
            "INSERT INTO checked (series, version, msgid) VALUES ('a-series', 2, 'r1@example.org')",
            [],
        )
        .expect("a tick is kept");
        old.pragma_update(None, "user_version", 1)
            .expect("the file is of layout v1");

        let store = Store::open(dir.path()).expect("the file opens");

        let ticked = store.ticked("a-series", 2).expect("the ticks are read");
        let mail = MsgId::new("r1@example.org");
        let seg0 = CommentKey::new("r1@example.org#aaaa000000000001#0");
        let seg1 = CommentKey::new("r1@example.org#bbbb000000000002#0");
        assert_eq!(ticked.legacy, BTreeSet::from([mail.clone()]));
        assert!(ticked.contains(&seg0, &mail));
        assert!(ticked.contains(&seg1, &mail));
        let meta = store.thread(KEY).expect("the thread is still there");
        assert_eq!(meta.blob_sha256, "abc");
        assert_eq!(
            meta.parsed, None,
            "nothing says whether the parse kept is the one that was recorded"
        );
        // What is kept from now on says of its own bytes.
        store
            .parsed(KEY, &Parsed::of("abc", "def"))
            .expect("the parse is recorded");
        assert_eq!(
            store.thread(KEY).expect("the thread is still there").parsed,
            Some(Parsed::of("abc", "def"))
        );
    }

    #[test]
    fn a_file_of_the_layout_before_that_has_the_column_already_is_laid_out_all_the_same() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(tables_v1()).expect("the tables are made");
        // Cut off after the column was added and before the layout was bumped.
        old.execute_batch("ALTER TABLE thread ADD COLUMN parse_sha256 TEXT")
            .expect("the column is there already");
        old.execute(
            "INSERT INTO checked (series, version, msgid) VALUES ('a-series', 2, 'r1@example.org')",
            [],
        )
        .expect("a tick is kept");
        old.pragma_update(None, "user_version", 1)
            .expect("the file says it is of layout v1");
        assert_eq!(said_of(&path), (1, true, false));

        let store = Store::open(dir.path()).expect("the file opens");

        assert_eq!(said_of(&path), (LAYOUT, true, true));
        assert_eq!(
            store
                .ticked("a-series", 2)
                .expect("the ticks are read")
                .legacy,
            BTreeSet::from([MsgId::new("r1@example.org")])
        );
    }

    #[test]
    fn a_file_that_says_nothing_of_its_layout_is_laid_out_whole_with_the_column_it_lacked() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(tables_v1())
            .expect("the tables are made, as layout v1 made them");
        // Cut off before anything was said of the layout, and from before the pauses were
        // kept: the thread is from before the column was known.
        old.execute_batch("DROP TABLE pause")
            .expect("no pause was kept then");
        old.execute(
            "INSERT INTO thread (key, base_url, inbox, root_msgid, fetched_at, blob_sha256)
             VALUES (?1, 'https://lore.kernel.org', 'all', 'p1@example.org', 7, 'abc')",
            params![KEY],
        )
        .expect("a thread is kept as it was");
        old.execute(
            "INSERT INTO checked (series, version, msgid) VALUES ('a-series', 2, 'r1@example.org')",
            [],
        )
        .expect("a tick is kept");
        assert_eq!(said_of(&path), (0, false, false));

        let store = Store::open(dir.path()).expect("the file opens");

        // The columns and tables are migrated before user_version is updated.
        assert_eq!(said_of(&path), (LAYOUT, true, true));
        assert_eq!(
            store
                .ticked("a-series", 2)
                .expect("the ticks are read")
                .legacy,
            BTreeSet::from([MsgId::new("r1@example.org")])
        );
        assert_eq!(
            store
                .thread(KEY)
                .expect("the thread is still there")
                .blob_sha256,
            "abc"
        );
        store
            .parsed(KEY, &Parsed::of("abc", "def"))
            .expect("what is kept says of its own bytes");
        let pauses: i64 = store
            .said(|connection| {
                connection.query_row("SELECT COUNT(*) FROM pause", [], |row| row.get(0))
            })
            .expect("the pauses are read");
        assert_eq!(pauses, 0, "the table of the pauses is there again");
    }

    #[test]
    fn a_file_that_says_it_is_laid_out_and_has_not_the_column_is_laid_out() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(tables_v1())
            .expect("the tables are made, as layout v1 made them");
        // Version stamped as LAYOUT before columns/tables were migrated.
        old.pragma_update(None, "user_version", LAYOUT)
            .expect("the file says it is laid out");
        old.execute(
            "INSERT INTO checked (series, version, msgid) VALUES ('a-series', 2, 'r1@example.org')",
            [],
        )
        .expect("a tick is kept");
        assert_eq!(said_of(&path), (LAYOUT, false, false));

        let store = Store::open(dir.path()).expect("the file opens");

        assert_eq!(said_of(&path), (LAYOUT, true, true));
        assert_eq!(
            store
                .ticked("a-series", 2)
                .expect("the ticks are read")
                .legacy,
            BTreeSet::from([MsgId::new("r1@example.org")])
        );
        store
            .parsed(KEY, &Parsed::of("abc", "def"))
            .expect("what is kept says of its own bytes");
    }

    #[test]
    fn legacy_v2_ticks_cover_all_segments_until_first_toggle_expands_them() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(&tables_v2())
            .expect("the v2 tables are made");
        old.execute(
            "INSERT INTO checked (series, version, msgid) VALUES ('a-series', 1, 'r1@example.org')",
            [],
        )
        .expect("a legacy whole-mail tick is kept");
        old.pragma_update(None, "user_version", 2)
            .expect("the file is of layout v2");
        drop(old);

        let store = Store::open(dir.path()).expect("the file migrates to v3");
        assert_eq!(said_of(&path), (LAYOUT, true, true));

        let mail = MsgId::new("r1@example.org");
        let seg0 = CommentKey::new("r1@example.org#1111111111111111#0");
        let seg1 = CommentKey::new("r1@example.org#2222222222222222#0");
        let seg2 = CommentKey::new("r1@example.org#3333333333333333#0");
        let siblings = vec![seg0.clone(), seg1.clone(), seg2.clone()];

        // Before any toggle, legacy whole-mail tick applies to all segments, not just segment 0.
        let before = store.ticked("a-series", 1).expect("the ticks are read");
        assert!(before.comments.is_empty());
        assert!(before.contains(&seg0, &mail));
        assert!(before.contains(&seg1, &mail));
        assert!(before.contains(&seg2, &mail));

        // First toggle (unticking seg1) atomically expands seg0 and seg2 into `checked` and
        // clears the legacy row for `r1@example.org`.
        store
            .set_ticked("a-series", 1, &seg1, &mail, &siblings, false)
            .expect("first toggle expands legacy tick");
        let after = store.ticked("a-series", 1).expect("the ticks are read");
        assert!(after.legacy.is_empty());
        assert!(after.contains(&seg0, &mail));
        assert!(!after.contains(&seg1, &mail));
        assert!(after.contains(&seg2, &mail));

        // Persists accurately across reopen, with no legacy row left behind.
        drop(store);
        let reopened = Store::open(dir.path()).expect("reopens cleanly");
        let restored = reopened.ticked("a-series", 1).expect("the ticks are read");
        assert!(restored.legacy.is_empty());
        assert_eq!(restored.comments, BTreeSet::from([seg0, seg2]));
        let legacy_rows: i64 = reopened
            .said(|conn| conn.query_row("SELECT COUNT(*) FROM checked_legacy", [], |r| r.get(0)))
            .expect("legacy count");
        assert_eq!(legacy_rows, 0);
    }

    #[test]
    fn a_file_laid_out_by_another_process_while_this_one_waited_opens_all_the_same() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        let old = Connection::open(&path).expect("the file opens");
        old.execute_batch(tables_v1()).expect("the tables are made");
        old.pragma_update(None, "user_version", 1)
            .expect("the file is of layout v1");

        // Another process has the turn and is laying the file out, and is not done with it.
        let mut other = Connection::open(&path).expect("the file opens");
        let work = other
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("the turn is taken");
        let (going, gone) = std::sync::mpsc::channel::<()>();
        let waiting = std::thread::spawn(move || {
            going
                .send(())
                .expect("the one holding the turn is listening");
            let started = std::time::Instant::now();
            (Store::open(dir.path()), started.elapsed())
        });
        gone.recv().expect("the other is about to open the file");
        let hold = Duration::from_millis(300);
        std::thread::sleep(hold);
        work.execute_batch(
            "ALTER TABLE thread ADD COLUMN parse_sha256 TEXT;
             ALTER TABLE checked RENAME TO checked_legacy;",
        )
        .expect("the other migrates old tables");
        work.execute_batch(TABLES)
            .expect("the other creates v3 tables");
        work.pragma_update(None, "user_version", LAYOUT)
            .expect("the other says so");
        work.commit().expect("the other is done");

        let (store, waited) = waiting.join().expect("the one waiting ends");
        assert!(
            waited >= hold / 2,
            "opened after {waited:?}: the one waiting was at the turn while the other held it"
        );
        let store = store.expect("the file opens");
        assert!(
            store
                .ticked("a-series", 2)
                .expect("the ticks are read")
                .is_empty()
        );
        store
            .parsed(KEY, &Parsed::of("abc", "def"))
            .expect("what is kept says of its own bytes");
    }

    #[test]
    fn a_file_laid_out_by_a_newer_loreroll_in_the_meantime_is_refused_and_left_as_it_is() {
        let (dir, store) = opened();
        drop(store);
        let path = dir.path().join(FILE);
        let newer = Connection::open(&path).expect("the file opens");
        newer
            .pragma_update(None, "user_version", LAYOUT + 1)
            .expect("a newer loreroll lays it out its way");

        let mut connection = Connection::open(&path).expect("the file opens");
        let refused = lay_out(&mut connection, &path)
            .expect_err("the file is of no layout this build lays out");

        assert!(
            refused
                .to_string()
                .contains(&format!("it is laid out as {}", LAYOUT + 1)),
            "{refused}"
        );
        let laid_out: i64 = newer
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("the layout is read");
        assert_eq!(
            laid_out,
            LAYOUT + 1,
            "the file is as the newer loreroll left it"
        );
    }
}
