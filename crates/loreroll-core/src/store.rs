//! What is kept from one run to the next, in one file: the ticks next to review comments, which
//! nothing else holds, and the index of the thread cache.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::model::{CommentKey, LoreLocator, MsgId};
use crate::{ENGINE_REVISION, SCHEMA_VERSION};

/// Name of the file in the state directory.
pub const FILE: &str = "loreroll.db";
/// The layout of the file, as `PRAGMA user_version` keeps it.
/// - v1: initial tables.
/// - v2: `thread.parse_sha256`.
/// - v3: per-comment `checked(series, version, comment_key, msgid)` with read-only fallback
///   table `checked_legacy(series, version, msgid)` for pre-v3 whole-mail ticks.
const LAYOUT: i64 = 3;
/// How long a caller waits for another process that is writing to the file.
const WAIT: Duration = Duration::from_secs(5);

/// The comments of one sent version that are ticked as seen to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticks {
    /// Individually ticked comment segments.
    pub comments: BTreeSet<CommentKey>,
    /// Pre-v3 whole-mail ticks that have not yet been expanded into per-comment rows on toggle.
    pub legacy: BTreeSet<MsgId>,
}

impl Ticks {
    /// Whether the comment segment `(key, msgid)` is currently ticked.
    pub fn contains(&self, key: &CommentKey, msgid: &MsgId) -> bool {
        self.comments.contains(key) || self.legacy.contains(msgid)
    }

    pub fn is_empty(&self) -> bool {
        self.comments.is_empty() && self.legacy.is_empty()
    }

    /// Applies a single-segment toggle in memory with the same semantics as [`Store::set_ticked`]:
    /// if `msgid` was held as a legacy whole-mail tick, its sibling segments are expanded first.
    pub fn apply(
        &mut self,
        key: &CommentKey,
        msgid: &MsgId,
        siblings: &[CommentKey],
        ticked: bool,
    ) {
        if self.legacy.remove(msgid) {
            for sibling in siblings {
                if sibling != key {
                    self.comments.insert(sibling.clone());
                }
            }
        }
        if ticked {
            self.comments.insert(key.clone());
        } else {
            self.comments.remove(key);
        }
    }
}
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

/// The state file. Every caller of the process takes it in turn, and so does the next process.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    connection: Mutex<Connection>,
}

impl Store {
    /// Opens the file in `dir`, making the directory, the file and its tables as need be.
    /// `Err` when the file cannot be opened, is no state file, or is laid out by a newer
    /// loreroll. A file that is not opened is left as it is: what it holds may be the ticks.
    pub fn open(dir: &Path) -> Result<Self, Error> {
        std::fs::create_dir_all(dir).map_err(|error| refused(dir, &error.to_string()))?;
        let path = dir.join(FILE);
        let mut connection =
            Connection::open(&path).map_err(|error| refused(&path, &error.to_string()))?;
        // In this mode a reader does not wait for a writer, which is what lets the interface
        // read the ticks while a sync writes the index. Where the file system cannot keep the
        // log, the file stays in the mode it opens in, where `WAIT` sees to the two.
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        connection
            .busy_timeout(WAIT)
            .map_err(|error| refused(&path, &error.to_string()))?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|error| refused(&path, &error.to_string()))?;
        if version > LAYOUT {
            return Err(unknown(&path, version));
        }
        // The tables are made only where there are none, and the version was once written
        // right after them: a file with a `thread` from before `parse_sha256` was known came
        // to say it is laid out, and has it not. The column is looked for, then, whatever the
        // version says.
        let laid_out = version == LAYOUT
            && has_column(&connection, "thread", "parse_sha256")
                .map_err(|error| refused(&path, &error.to_string()))?
            && has_column(&connection, "checked", "comment_key")
                .map_err(|error| refused(&path, &error.to_string()))?
            && table_exists(&connection, "checked_legacy")
                .map_err(|error| refused(&path, &error.to_string()))?;
        if !laid_out {
            lay_out(&mut connection, &path)?;
        }
        Ok(Self {
            path,
            connection: Mutex::new(connection),
        })
    }

    /// The user's state directory, on platforms that have one.
    pub fn user() -> Result<Self, Error> {
        dirs::state_dir()
            .ok_or_else(|| {
                refused(
                    Path::new("the user's state directory"),
                    "this platform has none",
                )
            })
            .and_then(|dir| Self::open(&dir.join("loreroll")))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The comments of version `version` of a series that are ticked. A tick is not carried
    /// from one version to the next: what was said of v2 says nothing of v3.
    pub fn ticked(&self, series: &str, version: u32) -> Result<Ticks, Error> {
        self.said(|connection| {
            let mut query = connection.prepare_cached(
                "SELECT comment_key FROM checked WHERE series = ?1 AND version = ?2",
            )?;
            let comments = query
                .query_map(params![series, version], |row| {
                    row.get::<_, String>(0).map(CommentKey::new)
                })?
                .collect::<rusqlite::Result<BTreeSet<_>>>()?;
            // Legacy rows act as a read-only fallback only while no per-comment row exists for
            // the same mail.
            let mut legacy_query = connection.prepare_cached(
                "SELECT msgid FROM checked_legacy
                 WHERE series = ?1 AND version = ?2
                   AND NOT EXISTS (
                       SELECT 1 FROM checked
                       WHERE checked.series = checked_legacy.series
                         AND checked.version = checked_legacy.version
                         AND checked.msgid = checked_legacy.msgid
                   )",
            )?;
            let legacy = legacy_query
                .query_map(params![series, version], |row| {
                    row.get::<_, String>(0).map(MsgId::new)
                })?
                .collect::<rusqlite::Result<BTreeSet<_>>>()?;
            Ok(Ticks { comments, legacy })
        })
    }

    /// Ticks or unticks comment segment `key` (carried by `msgid`) on version `version` of a
    /// series. If `msgid` was previously stored as a pre-v3 whole-mail tick, all `siblings` of
    /// that mail are atomically expanded into `checked` and the legacy row is removed.
    pub fn set_ticked(
        &self,
        series: &str,
        version: u32,
        key: &CommentKey,
        msgid: &MsgId,
        siblings: &[CommentKey],
        ticked: bool,
    ) -> Result<(), Error> {
        self.written(|connection| {
            let work = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let deleted_legacy = work.execute(
                "DELETE FROM checked_legacy WHERE series = ?1 AND version = ?2 AND msgid = ?3",
                params![series, version, msgid.as_str()],
            )?;
            if deleted_legacy > 0 {
                let already_expanded: bool = work
                    .query_row(
                        "SELECT 1 FROM checked WHERE series = ?1 AND version = ?2 AND msgid = ?3 LIMIT 1",
                        params![series, version, msgid.as_str()],
                        |_| Ok(true),
                    )
                    .optional()?
                    .unwrap_or(false);
                if !already_expanded {
                    for sibling in siblings {
                        if sibling != key {
                            work.execute(
                                "INSERT OR IGNORE INTO checked (series, version, comment_key, msgid)
                                 VALUES (?1, ?2, ?3, ?4)",
                                params![series, version, sibling.as_str(), msgid.as_str()],
                            )?;
                        }
                    }
                }
            }
            if ticked {
                work.execute(
                    "INSERT OR REPLACE INTO checked (series, version, comment_key, msgid)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![series, version, key.as_str(), msgid.as_str()],
                )?;
            } else {
                work.execute(
                    "DELETE FROM checked WHERE series = ?1 AND version = ?2 AND comment_key = ?3",
                    params![series, version, key.as_str()],
                )?;
            }
            work.commit()
        })
    }

    /// The thread the cache holds under `key`. `None` when the file cannot say as well as when
    /// it holds none: the cache is built again from the archive, so a damaged row is a miss.
    pub(crate) fn thread(&self, key: &str) -> Option<Meta> {
        self.asked(|connection| {
            connection
                .query_row(
                    "SELECT base_url, inbox, root_msgid, etag, last_modified, fetched_at,
                            blob_sha256, parsed_sha256, parsed_engine_revision,
                            parsed_schema_version, parse_sha256
                     FROM thread WHERE key = ?1",
                    [key],
                    |row| {
                        let parsed_of = row.get::<_, Option<String>>(7)?;
                        let engine_revision = row.get::<_, Option<u32>>(8)?;
                        let schema_version = row.get::<_, Option<u16>>(9)?;
                        let parse = row.get::<_, Option<String>>(10)?;
                        let parsed = parsed_of
                            .zip(parse)
                            .zip(engine_revision.zip(schema_version))
                            .map(
                                |(
                                    (blob_sha256, parse_sha256),
                                    (engine_revision, schema_version),
                                )| {
                                    Parsed {
                                        blob_sha256,
                                        parse_sha256,
                                        engine_revision,
                                        schema_version,
                                    }
                                },
                            );
                        Ok(Meta {
                            locator: LoreLocator {
                                base_url: row.get(0)?,
                                inbox: row.get(1)?,
                                msgid: MsgId::new(row.get::<_, String>(2)?),
                            },
                            etag: row.get(3)?,
                            last_modified: row.get(4)?,
                            fetched_at: u64::try_from(row.get::<_, i64>(5)?).unwrap_or(0),
                            blob_sha256: row.get(6)?,
                            parsed,
                        })
                    },
                )
                .optional()
        })
    }

    /// The key of the thread that holds `msgid`, on the instance and in the inbox that
    /// `locator` names.
    pub(crate) fn thread_holding(&self, locator: &LoreLocator, msgid: &MsgId) -> Option<String> {
        self.asked(|connection| {
            connection
                .query_row(
                    "SELECT key FROM msgid WHERE base_url = ?1 AND inbox = ?2 AND msgid = ?3",
                    params![instance(&locator.base_url), locator.inbox, msgid.as_str()],
                    |row| row.get(0),
                )
                .optional()
        })
    }

    /// Records the thread the cache keeps under `key`, and every one of `msgids` as being in
    /// it. Both are written together, or not at all.
    pub(crate) fn keep(&self, key: &str, meta: &Meta, msgids: &[MsgId]) -> Result<(), Error> {
        self.written(|connection| {
            let work = connection.transaction()?;
            work.execute(
                "INSERT INTO thread (key, base_url, inbox, root_msgid, etag, last_modified,
                                     fetched_at, blob_sha256, parsed_sha256,
                                     parsed_engine_revision, parsed_schema_version,
                                     parse_sha256)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(key) DO UPDATE SET
                     etag = excluded.etag,
                     last_modified = excluded.last_modified,
                     fetched_at = excluded.fetched_at,
                     blob_sha256 = excluded.blob_sha256,
                     parsed_sha256 = excluded.parsed_sha256,
                     parsed_engine_revision = excluded.parsed_engine_revision,
                     parsed_schema_version = excluded.parsed_schema_version,
                     parse_sha256 = excluded.parse_sha256",
                params![
                    key,
                    instance(&meta.locator.base_url),
                    meta.locator.inbox,
                    meta.locator.msgid.as_str(),
                    meta.etag,
                    meta.last_modified,
                    kept(meta.fetched_at),
                    meta.blob_sha256,
                    meta.parsed
                        .as_ref()
                        .map(|parsed| parsed.blob_sha256.as_str()),
                    meta.parsed.as_ref().map(|parsed| parsed.engine_revision),
                    meta.parsed.as_ref().map(|parsed| parsed.schema_version),
                    meta.parsed
                        .as_ref()
                        .map(|parsed| parsed.parse_sha256.as_str()),
                ],
            )?;
            for msgid in msgids {
                work.execute(
                    "INSERT INTO msgid (base_url, inbox, msgid, key)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(base_url, inbox, msgid) DO UPDATE SET key = excluded.key",
                    params![
                        instance(&meta.locator.base_url),
                        meta.locator.inbox,
                        msgid.as_str(),
                        key
                    ],
                )?;
            }
            work.commit()
        })
    }

    /// Records that the archive confirmed the thread under `key` just now.
    pub(crate) fn confirmed(&self, key: &str) -> Result<(), Error> {
        self.written(|connection| {
            connection
                .execute(
                    "UPDATE thread SET fetched_at = ?2 WHERE key = ?1",
                    params![key, kept(now())],
                )
                .map(|_| ())
        })
    }

    /// Records the parse kept for the thread under `key`.
    pub(crate) fn parsed(&self, key: &str, parsed: &Parsed) -> Result<(), Error> {
        self.written(|connection| {
            connection
                .execute(
                    "UPDATE thread SET parsed_sha256 = ?2, parsed_engine_revision = ?3,
                                        parsed_schema_version = ?4, parse_sha256 = ?5
                     WHERE key = ?1",
                    params![
                        key,
                        parsed.blob_sha256,
                        parsed.engine_revision,
                        parsed.schema_version,
                        parsed.parse_sha256
                    ],
                )
                .map(|_| ())
        })
    }

    /// The pause the instance at `base_url` asked for, while it is still on.
    pub(crate) fn pause(&self, base_url: &str) -> Option<(u16, Duration)> {
        self.asked(|connection| {
            connection
                .query_row(
                    "SELECT status, until FROM pause WHERE base_url = ?1",
                    [instance(base_url)],
                    |row| Ok((row.get::<_, u16>(0)?, row.get::<_, i64>(1)?)),
                )
                .optional()
        })
        .map(|(status, until)| {
            let until = u64::try_from(until).unwrap_or(0);
            (
                status,
                Duration::from_millis(until.saturating_sub(now_millis())),
            )
        })
    }

    /// Writes the pause down, so that the next process leaves that instance alone as well.
    pub(crate) fn set_pause(
        &self,
        base_url: &str,
        status: u16,
        left: Duration,
    ) -> Result<(), Error> {
        let until =
            now_millis().saturating_add(u64::try_from(left.as_millis()).unwrap_or(u64::MAX));
        self.written(|connection| {
            connection
                .execute(
                    "INSERT INTO pause (base_url, status, until) VALUES (?1, ?2, ?3)
                     ON CONFLICT(base_url) DO UPDATE SET
                         status = excluded.status,
                         until = excluded.until",
                    params![instance(base_url), status, kept(until)],
                )
                .map(|_| ())
        })
    }

    /// Asks the file, and returns what the caller needs to hear went wrong.
    fn said<T>(
        &self,
        ask: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> Result<T, Error> {
        ask(&mut self.locked()).map_err(|error| refused(&self.path, &error.to_string()))
    }

    /// Asks the file. Whatever goes wrong is an answer of nothing.
    fn asked<T>(
        &self,
        ask: impl FnOnce(&mut Connection) -> rusqlite::Result<Option<T>>,
    ) -> Option<T> {
        ask(&mut self.locked()).ok().flatten()
    }

    /// Changes the file, and says what went wrong when something did.
    fn written(
        &self,
        write: impl FnOnce(&mut Connection) -> rusqlite::Result<()>,
    ) -> Result<(), Error> {
        self.said(write)
    }

    fn locked(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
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

/// What the cache knows of a thread it keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Meta {
    /// The thread's address, with the Message-ID of its first mail.
    pub(crate) locator: LoreLocator,
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
    /// When the archive last confirmed this copy, as unix seconds.
    pub(crate) fetched_at: u64,
    /// SHA-256 of the compressed thread as the archive served it.
    pub(crate) blob_sha256: String,
    /// The parse kept for the thread, when the file says of one.
    pub(crate) parsed: Option<Parsed>,
}

/// What a kept parse was made of, and which bytes it is. The thread is parsed again whenever
/// any of it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Parsed {
    pub(crate) blob_sha256: String,
    /// SHA-256 of the bytes of the parse itself. The file is read back from a directory
    /// others write to: it is taken to be this parse only while it still hashes so.
    pub(crate) parse_sha256: String,
    pub(crate) engine_revision: u32,
    pub(crate) schema_version: u16,
}

impl Parsed {
    /// The stamp of a parse this build makes of the mail `blob_sha256` names, whose own
    /// bytes hash to `parse_sha256`.
    pub(crate) fn of(blob_sha256: &str, parse_sha256: &str) -> Self {
        Self {
            blob_sha256: blob_sha256.to_string(),
            parse_sha256: parse_sha256.to_string(),
            engine_revision: ENGINE_REVISION,
            schema_version: SCHEMA_VERSION,
        }
    }

    /// Whether this build reads a parse so stamped, made of the mail `blob_sha256` names.
    pub(crate) fn current(&self, blob_sha256: &str) -> bool {
        self.blob_sha256 == blob_sha256
            && self.engine_revision == ENGINE_REVISION
            && self.schema_version == SCHEMA_VERSION
    }
}

/// How an instance is named in the file, as `https://lore.kernel.org`.
fn instance(base_url: &str) -> String {
    base_url.trim_end_matches('/').to_string()
}

/// A point in time as the file keeps it: the file holds signed integers, and no point in time
/// lies beyond what they say.
fn kept(time: u64) -> i64 {
    i64::try_from(time).unwrap_or(i64::MAX)
}

fn refused(path: &Path, message: &str) -> Error {
    Error::State {
        path: path.display().to_string(),
        message: message.to_string(),
    }
}

/// Now, as unix milliseconds.
fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// Now, as unix seconds.
pub(crate) fn now() -> u64 {
    now_millis() / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn ticks_are_kept_per_comment_segment_and_past_reopening() {
        let (dir, store) = opened();
        let mail = MsgId::new("r1@example.org");
        let seg0 = CommentKey::new("r1@example.org#aaaa000000000001#0");
        let seg1 = CommentKey::new("r1@example.org#bbbb000000000002#0");
        let seg2 = CommentKey::new("r1@example.org#cccc000000000003#0");
        let siblings = vec![seg0.clone(), seg1.clone(), seg2.clone()];

        // Tick segment 0 and segment 1 in the same mail, then untick segment 1 alone.
        store
            .set_ticked("a-series", 2, &seg0, &mail, &siblings, true)
            .expect("seg0 is ticked");
        store
            .set_ticked("a-series", 2, &seg1, &mail, &siblings, true)
            .expect("seg1 is ticked");
        store
            .set_ticked("a-series", 2, &seg1, &mail, &siblings, false)
            .expect("seg1 is unticked");

        let ticked =
            |series: &str, version: u32| store.ticked(series, version).expect("the ticks are read");
        let v2 = ticked("a-series", 2);
        assert!(v2.contains(&seg0, &mail));
        assert!(!v2.contains(&seg1, &mail));
        assert!(!v2.contains(&seg2, &mail));
        assert_eq!(v2.comments, BTreeSet::from([seg0.clone()]));
        assert!(v2.legacy.is_empty());
        // What was said of v2 says nothing of v3, nor of another series.
        assert!(ticked("a-series", 3).is_empty());
        assert!(ticked("another-series", 2).is_empty());

        let reopened = Store::open(dir.path()).expect("the state file opens again");
        let restored = reopened.ticked("a-series", 2).expect("the ticks are read");
        assert!(restored.contains(&seg0, &mail));
        assert!(!restored.contains(&seg1, &mail));
        assert!(!restored.contains(&seg2, &mail));
    }

    #[test]
    fn a_file_that_is_no_state_file_is_left_as_it_is() {
        let dir = tempfile::tempdir().expect("a state directory");
        let path = dir.path().join(FILE);
        std::fs::write(&path, b"not a state file").expect("the file is written");

        let refused = Store::open(dir.path()).expect_err("the file is no state file");

        assert!(matches!(&refused, Error::State { .. }), "{refused}");
        assert_eq!(
            std::fs::read(&path).expect("the file is still there"),
            b"not a state file"
        );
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

    #[test]
    fn the_file_is_kept_so_that_reading_does_not_wait_for_writing() {
        let (_dir, store) = opened();

        let mode: String = store
            .said(|connection| connection.query_row("PRAGMA journal_mode", [], |row| row.get(0)))
            .expect("the mode is read");

        assert_eq!(mode, "wal");
    }

    #[test]
    fn the_index_tells_which_thread_holds_a_message_id() {
        let (_dir, store) = opened();
        let address = LoreLocator {
            base_url: "https://lore.kernel.org".into(),
            inbox: "all".into(),
            msgid: MsgId::new("p1@example.org"),
        };
        let meta = Meta {
            locator: address.clone(),
            etag: Some("\"v1\"".into()),
            last_modified: None,
            fetched_at: 7,
            blob_sha256: "abc".into(),
            parsed: Some(Parsed::of("abc", "def")),
        };
        store
            .keep(
                KEY,
                &meta,
                &[MsgId::new("p1@example.org"), MsgId::new("r1@example.org")],
            )
            .expect("the thread is kept");

        assert_eq!(store.thread(KEY), Some(meta.clone()));
        assert_eq!(
            store
                .thread_holding(&address, &MsgId::new("r1@example.org"))
                .as_deref(),
            Some(KEY)
        );
        // The same identifier in another inbox, or one the thread does not hold, leads nowhere.
        let elsewhere = LoreLocator {
            inbox: "git".into(),
            ..address.clone()
        };
        assert_eq!(
            store.thread_holding(&elsewhere, &MsgId::new("r1@example.org")),
            None
        );
        assert_eq!(
            store.thread_holding(&address, &MsgId::new("nobody@example.org")),
            None
        );

        // The archive's word starts the clock again.
        store.confirmed(KEY).expect("the thread is confirmed");
        assert!(
            store
                .thread(KEY)
                .expect("the thread is still there")
                .fetched_at
                >= 7
        );

        // A parse another build made is not said to be one this build reads.
        let other_build = Parsed {
            blob_sha256: "abc".into(),
            parse_sha256: "def".into(),
            engine_revision: ENGINE_REVISION + 1,
            schema_version: SCHEMA_VERSION,
        };
        store
            .parsed(KEY, &other_build)
            .expect("the parse is recorded");
        assert!(
            !store
                .thread(KEY)
                .expect("the thread is still there")
                .parsed
                .expect("the file says of a parse")
                .current("abc")
        );

        // A thread that was never kept, and a key that is no key.
        assert_eq!(store.thread("../../outside"), None);
    }

    #[test]
    fn a_pause_is_kept_for_one_instance_and_for_as_long_as_it_was_asked() {
        let (_dir, store) = opened();
        store
            .set_pause("https://lore.kernel.org/", 503, Duration::from_secs(120))
            .expect("the pause is kept");

        let (status, left) = store
            .pause("https://lore.kernel.org")
            .expect("the pause is on");
        assert_eq!(status, 503);
        assert!(
            (Duration::from_secs(100)..=Duration::from_secs(120)).contains(&left),
            "{left:?}"
        );
        assert_eq!(store.pause("https://elsewhere.example.org"), None);

        // One that is over is no pause.
        store
            .set_pause("https://lore.kernel.org", 429, Duration::ZERO)
            .expect("the pause is kept");
        assert_eq!(
            store.pause("https://lore.kernel.org"),
            Some((429, Duration::ZERO))
        );
    }
}
