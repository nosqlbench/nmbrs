// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The layout of a session's store: which one a store file is in, the
//! tables that differ between the two this build knows, and what is
//! done with a store recorded in the earlier one (SRD-77 §Invariants,
//! 6; SRD-93 M1 for the levels).
//!
//! A store states its level in `PRAGMA user_version`:
//!
//! | level | tables | read indexes |
//! |---|---|---|
//! | 3 | the earlier layout | not built |
//! | 4 | the earlier layout | built |
//! | 5 | the layout this build writes | not built |
//! | 6 | the layout this build writes | built |
//!
//! The layouts differ in three tables:
//!
//! - `metric_instance`. A series measured for the whole session has no
//!   execution, and its `exec_id` is NULL. The earlier layout held such
//!   a series under execution 0, and wrote a row of `executions` to
//!   stand for that execution.
//! - `instance_scope_event`, whose `exec_id` is NULL in the same case,
//!   and which is keyed by the series and the event.
//! - `session_metadata`, keyed by session and key. The earlier layout
//!   keyed it by key alone, so it held one session's values.
//!
//! A store in the earlier layout is read as it is, and is not recorded
//! into: [`refuse_recording_into`] is asked before a session is resumed
//! or refined, and the session's writer refuses such a store as well.
//! Nothing converts a recorded store. A report's working copy of one is
//! brought to this build's layout by
//! [`SqliteReporter::open_working_copy`](super::SqliteReporter::open_working_copy),
//! and it is the copy that changes.
//!
//! A store below level 3 predates the lifecycle table, and is not
//! opened.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, params};

/// The level of a store whose tables are this build's and whose read
/// indexes are not built yet.
pub(super) const TABLES: i64 = 5;
/// The level of a store whose tables are this build's and whose read
/// indexes are built.
pub(super) const INDEXED: i64 = 6;
/// The earlier layout's two levels: tables, and tables with indexes.
const EARLIER_TABLES: i64 = 3;
const EARLIER_INDEXED: i64 = 4;

/// Which layout a store's tables are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreLayout {
    /// The store has no tables yet.
    Empty,
    /// The layout this build writes.
    Current,
    /// The layout before it: read, and never recorded into.
    Earlier,
}

/// The level a store states.
pub fn level(conn: &Connection) -> Result<i64, String> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| format!("failed to read the store's level: {e}"))
}

/// Whether a store at `level` has its read indexes.
pub fn is_indexed(level: i64) -> bool {
    level == EARLIER_INDEXED || level >= INDEXED
}

impl StoreLayout {
    /// The layout of the store `conn` is open on.
    ///
    /// A level above this build's is a later build's store, which this
    /// build reads as its own. A store below level 3, or one that has
    /// tables and states no level, is refused.
    pub fn of(conn: &Connection) -> Result<Self, String> {
        let level = level(conn)?;
        match level {
            0 => {
                let tables: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM sqlite_master \
                         WHERE type = 'table' AND name = 'metric_instance'",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(|e| format!("failed to read the store's tables: {e}"))?;
                if tables == 0 {
                    Ok(Self::Empty)
                } else {
                    Err(
                        "the store has tables and states no level, so its layout is not known"
                            .to_string(),
                    )
                }
            }
            EARLIER_TABLES | EARLIER_INDEXED => Ok(Self::Earlier),
            level if level >= TABLES => Ok(Self::Current),
            level => Err(format!(
                "the store is at level {level}, from before the lifecycle table, \
                 and this build does not read it"
            )),
        }
    }

    /// The level a store of this layout states once its read indexes
    /// are built.
    pub(super) fn indexed_level(self) -> i64 {
        match self {
            Self::Earlier => EARLIER_INDEXED,
            Self::Empty | Self::Current => INDEXED,
        }
    }
}

/// The layout of the store file at `db`, read without writing to it or
/// beside it.
///
/// A store that was shut down is one file, and is read as it stands. A
/// store with a write-ahead log holding rows beside it is read through
/// the log, which is where its newest state is.
pub fn layout_of_file(db: &Path) -> Result<StoreLayout, String> {
    let wal = {
        let mut name = db.as_os_str().to_os_string();
        name.push("-wal");
        std::path::PathBuf::from(name)
    };
    let through_log = std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0);
    let conn = if through_log {
        Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)
    } else {
        // `immutable=1`: the file alone is read, and no log or shared
        // memory file is created beside a store whose header still
        // says it is in write-ahead mode.
        let uri = format!("file:{}?immutable=1", uri_path(db));
        Connection::open_with_flags(
            uri,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
    }
    .map_err(|e| format!("open '{}': {e}", db.display()))?;
    StoreLayout::of(&conn).map_err(|e| format!("'{}': {e}", db.display()))
}

/// `path` as the path part of a `file:` URI: the characters a URI
/// reads as its own syntax are percent-encoded.
fn uri_path(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'%' | b'?' | b'#' => out.push_str(&format!("%{byte:02X}")),
            other => out.push(other as char),
        }
    }
    out
}

/// Refuse to record into the session whose store is at `db`, when that
/// store is in the earlier layout (SRD-77 §Invariants, 6).
///
/// Asked before a session is resumed or refined. A session that has no
/// store yet, and one whose store is in this build's layout, pass.
pub fn refuse_recording_into(db: &Path) -> Result<(), String> {
    if !db.exists() {
        return Ok(());
    }
    match layout_of_file(db)? {
        StoreLayout::Empty | StoreLayout::Current => Ok(()),
        StoreLayout::Earlier => Err(recording_refusal(&db.display().to_string())),
    }
}

/// The SQL condition that the series `alias` (a row of
/// `metric_instance`) is a series of the whole session, in either
/// layout: it has no execution in this build's, and the earlier one
/// held it under execution 0, which no execution is numbered.
pub fn series_of_the_session(alias: &str) -> String {
    format!("({alias}.exec_id IS NULL OR {alias}.exec_id = 0)")
}

/// What is said when a store in the earlier layout is asked to record.
pub(super) fn recording_refusal(store: &str) -> String {
    format!(
        "the session's store '{store}' was recorded in an earlier layout. \
         It can be read and reported on as it is, and this build does not \
         record into it: the session cannot be resumed or refined. Start a \
         new session."
    )
}

/// The table of series, named `name`.
///
/// A series' identity is its `spec`: the OpenMetrics sample text
/// `name{k="v",…}`, sorted by key, so two label sets that are equal as
/// a mapping are one row.
///
/// `session` and `exec_id` say what the series is anchored to (SRD-77
/// §Invariants, 6). A series an execution recorded names both, and the
/// pair must be a row of `executions`. A series measured for the whole
/// session names its session and has no execution: its `exec_id` is
/// NULL, and a foreign key with a NULL in it asks for no parent row.
pub(super) fn series_table(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
            id INTEGER PRIMARY KEY,
            family_id INTEGER NOT NULL REFERENCES metric_family(id),
            spec TEXT NOT NULL UNIQUE,
            session TEXT NOT NULL DEFAULT '',
            exec_id INTEGER,
            FOREIGN KEY (session, exec_id)
                REFERENCES executions(session, exec_id)
                DEFERRABLE INITIALLY DEFERRED
        );"
    )
}

/// The table of series' scope events (SRD-93 M1), named `name`: one
/// `enter` and at most one `exit` row for a series. A series belongs
/// to one execution or to none, so the series and the event are the
/// key; `exec_id` is NULL for a series of the whole session.
pub(super) fn scope_event_table(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
            instance_id      INTEGER NOT NULL REFERENCES metric_instance(id),
            session          TEXT    NOT NULL,
            exec_id          INTEGER,
            event            TEXT    NOT NULL CHECK (event IN ('enter','exit')),
            reason           TEXT    NOT NULL,
            at_utc_nanos     INTEGER NOT NULL,
            at_session_nanos INTEGER NOT NULL,
            spec             TEXT    NOT NULL,
            PRIMARY KEY (instance_id, event)
        ) WITHOUT ROWID;"
    )
}

/// The table of a session's key/value rows, named `name`: its id, the
/// origin of its clock, and the report tables stored in it. A row is
/// one session's (SRD-77 §Invariants, 6). What varies by execution is
/// in `execution_metadata`.
pub(super) fn session_key_value_table(name: &str) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS {name} (
            session TEXT NOT NULL,
            key     TEXT NOT NULL,
            value   TEXT,
            PRIMARY KEY (session, key)
        );"
    )
}

/// The key a session's clock origin is stored under (SRD-93 M2).
pub(super) const EPOCH_KEY: &str = "session_epoch_utc_nanos";

/// The views that give session time over `executions` and
/// `phase_outcomes` (SRD-93 M2): a row's time less the origin of its
/// own session's clock.
pub(super) const SESSION_TIME_VIEWS: &str = "\
    CREATE VIEW IF NOT EXISTS v_executions_session AS
        SELECT e.*,
               e.started_at_nanos - (SELECT CAST(m.value AS INTEGER)
                   FROM session_metadata m
                   WHERE m.session = e.session
                     AND m.key = 'session_epoch_utc_nanos')
                   AS started_at_session_nanos,
               e.ended_at_nanos - (SELECT CAST(m.value AS INTEGER)
                   FROM session_metadata m
                   WHERE m.session = e.session
                     AND m.key = 'session_epoch_utc_nanos')
                   AS ended_at_session_nanos
        FROM executions e;
    CREATE VIEW IF NOT EXISTS v_phase_outcomes_session AS
        SELECT p.*,
               p.started_at_nanos - (SELECT CAST(m.value AS INTEGER)
                   FROM session_metadata m
                   WHERE m.session = p.session
                     AND m.key = 'session_epoch_utc_nanos')
                   AS started_at_session_nanos,
               p.ended_at_nanos - (SELECT CAST(m.value AS INTEGER)
                   FROM session_metadata m
                   WHERE m.session = p.session
                     AND m.key = 'session_epoch_utc_nanos')
                   AS ended_at_session_nanos
        FROM phase_outcomes p;";

/// Whether the store's key/value rows say which session each is of.
/// They do in this build's layout. A store whose table lacks the
/// column, or has no such table, answers no.
pub fn key_value_is_by_session(conn: &Connection) -> bool {
    let Ok(mut statement) = conn.prepare("PRAGMA table_info(session_metadata)") else {
        return false;
    };
    let Ok(names) = statement.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    names.flatten().any(|name| name == "session")
}

/// The value the store holds for `session` under `key`.
///
/// A store in the earlier layout holds one session's values under
/// their keys alone, and they are read as `session`'s.
pub fn session_value(conn: &Connection, session: &str, key: &str) -> Option<String> {
    if key_value_is_by_session(conn) {
        conn.query_row(
            "SELECT value FROM session_metadata WHERE session = ?1 AND key = ?2",
            params![session, key],
            |r| r.get::<_, Option<String>>(0),
        )
    } else {
        conn.query_row(
            "SELECT value FROM session_metadata WHERE key = ?1",
            params![key],
            |r| r.get::<_, Option<String>>(0),
        )
    }
    .ok()
    .flatten()
}

/// The key/value rows whose key is like `key_like` (a `LIKE` pattern),
/// in key order, of one session.
///
/// A store that holds several sessions (SRD-116 §13) holds each one's
/// rows. A reader that asks for a definition without naming a session
/// is given the rows of the first session that has any: the first one
/// written to the store.
pub fn stored_values_like(conn: &Connection, key_like: &str) -> Vec<(String, String)> {
    let sql = if key_value_is_by_session(conn) {
        "SELECT key, value FROM session_metadata \
         WHERE key LIKE ?1 AND session = (\
             SELECT session FROM session_metadata WHERE key LIKE ?1 ORDER BY rowid LIMIT 1) \
         ORDER BY key"
    } else {
        "SELECT key, value FROM session_metadata WHERE key LIKE ?1 ORDER BY key"
    };
    conn.prepare(sql)
        .and_then(|mut statement| {
            statement
                .query_map([key_like], |r| Ok((r.get(0)?, r.get(1)?)))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
}

/// The value stored under exactly `key`, of the first session that has
/// one ([`stored_values_like`] says which that is).
pub fn stored_value(conn: &Connection, key: &str) -> Option<String> {
    let sql = if key_value_is_by_session(conn) {
        "SELECT value FROM session_metadata WHERE key = ?1 ORDER BY rowid LIMIT 1"
    } else {
        "SELECT value FROM session_metadata WHERE key = ?1"
    };
    conn.query_row(sql, [key], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
}

/// The sessions a store in the earlier layout holds: the ones its
/// executions and series name, and the id it stored for itself.
fn sessions_of_earlier(conn: &Connection) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare(
            "SELECT session FROM executions WHERE session != '' \
             UNION SELECT session FROM metric_instance WHERE session != '' \
             UNION SELECT value FROM session_metadata \
                   WHERE key = 'session' AND value IS NOT NULL AND value != '' \
             ORDER BY 1",
        )
        .map_err(|e| format!("read the store's sessions: {e}"))?;
    let sessions = statement
        .query_map([], |r| r.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<String>>>())
        .map_err(|e| format!("read the store's sessions: {e}"))?;
    Ok(sessions)
}

/// Bring a working copy of a store to the layout this build writes.
///
/// For a copy only: a report copies each session's store before it
/// reads it, and the copy is what this changes. A recorded session's
/// own store is never handed here (SRD-77 §Invariants, 6).
///
/// From the earlier layout:
///
/// - a series held under execution 0 becomes a series of no execution,
///   and so do its scope events;
/// - the rows of `executions` that were written to stand for execution
///   0 are left out;
/// - each key/value row becomes a row of every session the store
///   holds. A store that names no session keeps its rows under the
///   empty name.
///
/// A copy that is already in this build's layout, or has no tables, is
/// left as it is.
pub(super) fn bring_copy_to_current(conn: &Connection) -> Result<(), String> {
    match StoreLayout::of(conn)? {
        StoreLayout::Empty | StoreLayout::Current => return Ok(()),
        StoreLayout::Earlier => {}
    }
    let mut sessions = sessions_of_earlier(conn)?;
    if sessions.is_empty() {
        sessions.push(String::new());
    }
    // A table is replaced by a new one under its name, which the rows
    // of other tables go on referring to. Foreign keys are checked
    // again once the tables are in place; the setting cannot change
    // inside a transaction.
    conn.execute_batch("PRAGMA foreign_keys=OFF;")
        .map_err(|e| format!("convert the copy: {e}"))?;
    let converted = (|| -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(&format!(
            "DROP VIEW IF EXISTS v_executions_session;
             DROP VIEW IF EXISTS v_phase_outcomes_session;
             {series}
             INSERT INTO metric_instance_current (id, family_id, spec, session, exec_id)
                 SELECT id, family_id, spec, session, NULLIF(exec_id, 0) FROM metric_instance;
             DROP TABLE metric_instance;
             ALTER TABLE metric_instance_current RENAME TO metric_instance;
             DELETE FROM executions WHERE exec_id = 0 AND verb = 'pending';
             {events}
             INSERT INTO instance_scope_event_current
                 (instance_id, session, exec_id, event, reason,
                  at_utc_nanos, at_session_nanos, spec)
                 SELECT instance_id, session, NULLIF(exec_id, 0), event, reason,
                        at_utc_nanos, at_session_nanos, spec
                 FROM instance_scope_event;
             DROP TABLE instance_scope_event;
             ALTER TABLE instance_scope_event_current RENAME TO instance_scope_event;
             {key_value}",
            series = series_table("metric_instance_current"),
            events = scope_event_table("instance_scope_event_current"),
            key_value = session_key_value_table("session_metadata_current"),
        ))?;
        for session in &sessions {
            tx.execute(
                "INSERT INTO session_metadata_current (session, key, value) \
                 SELECT ?1, key, value FROM session_metadata",
                params![session],
            )?;
        }
        tx.execute_batch(&format!(
            "DROP TABLE session_metadata;
             ALTER TABLE session_metadata_current RENAME TO session_metadata;
             {SESSION_TIME_VIEWS}
             PRAGMA user_version = {TABLES};"
        ))?;
        tx.commit()
    })();
    let restored = conn.execute_batch("PRAGMA foreign_keys=ON;");
    converted.map_err(|e| format!("convert the copy: {e}"))?;
    restored.map_err(|e| format!("convert the copy: {e}"))
}

mod newest;
pub use newest::{newest_execution, newest_execution_in};

#[cfg(test)]
mod tests;
