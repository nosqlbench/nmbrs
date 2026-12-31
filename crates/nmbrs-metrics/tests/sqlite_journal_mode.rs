// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-93 A4 — the journal mode of a session's `metrics.db` belongs
//! to the session's writer.
//!
//! `SqliteReporter::open_live` puts the database in WAL mode and
//! `consolidate_wal` returns it to rollback-journal mode. Every other
//! opener takes the mode it finds. These tests hold the result that
//! matters to whoever keeps a session directory: once a session has
//! ended, its database is one self-contained file, and opening it
//! again, to write or only to read, leaves nothing beside it.
//!
//! The mode is read from the file's header, bytes 18 and 19 (the file
//! format write and read versions: 1 = rollback journal, 2 = WAL), so
//! that looking at it opens no connection.

#![cfg(feature = "sqlite")]

use std::path::{Path, PathBuf};

use nmbrs_metrics::reporters::sqlite::SqliteReporter;

/// Header bytes for a database in rollback-journal mode.
const ROLLBACK: [u8; 2] = [1, 1];
/// Header bytes for a database in WAL mode.
const WAL: [u8; 2] = [2, 2];

/// A directory of this test's own under the redirected `TMPDIR`
/// (`target/test-tmp`), removed on drop.
struct Sandbox {
    path: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "nmbrs-journal-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create sandbox");
        Self { path }
    }

    fn db(&self) -> PathBuf {
        self.path.join("metrics.db")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The journal mode recorded in the database file's header.
fn header_mode(db: &Path) -> [u8; 2] {
    let bytes = std::fs::read(db).expect("read db file");
    [bytes[18], bytes[19]]
}

/// The `-wal` and `-shm` files beside `db` that exist.
fn side_files(db: &Path) -> Vec<String> {
    ["-wal", "-shm"]
        .iter()
        .map(|suffix| format!("{}{suffix}", db.display()))
        .filter(|path| Path::new(path).exists())
        .collect()
}

/// Run one session's worth of the writer's lifecycle: open live,
/// write, consolidate, close.
fn run_and_end_a_session(db: &Path) {
    let mut writer = SqliteReporter::open_live(db).expect("open live");
    writer.record_session("s1").unwrap();
    assert_eq!(header_mode(db), WAL, "a live session's db is in WAL mode");
    writer.consolidate_wal();
}

#[test]
fn new_creates_a_db_in_rollback_mode() {
    let sb = Sandbox::new("fresh");
    let db = sb.db();
    {
        let mut reporter = SqliteReporter::new(&db).expect("open");
        reporter.record_session("s1").unwrap();
    }
    assert_eq!(header_mode(&db), ROLLBACK);
    assert!(side_files(&db).is_empty(), "{:?}", side_files(&db));
}

#[test]
fn an_ended_session_is_one_rollback_mode_file() {
    let sb = Sandbox::new("ended");
    let db = sb.db();
    run_and_end_a_session(&db);
    assert_eq!(header_mode(&db), ROLLBACK);
    assert!(side_files(&db).is_empty(), "{:?}", side_files(&db));
}

/// The defect this file was written for: a run's own end-of-run
/// summary and report opened the consolidated database through
/// `SqliteReporter::new`, which then set WAL mode again.
#[test]
fn opening_an_ended_session_again_keeps_rollback_mode() {
    let sb = Sandbox::new("reopen");
    let db = sb.db();
    run_and_end_a_session(&db);
    {
        let mut reporter = SqliteReporter::new(&db).expect("reopen");
        // A write, as `summary --create` makes one.
        reporter
            .set_session_metadata("s1", "note", "written after the session ended")
            .unwrap();
    }
    assert_eq!(header_mode(&db), ROLLBACK);
    assert!(side_files(&db).is_empty(), "{:?}", side_files(&db));
}

#[test]
fn a_read_only_reader_of_an_ended_session_leaves_no_side_files() {
    let sb = Sandbox::new("readonly");
    let db = sb.db();
    run_and_end_a_session(&db);
    // What `summary`, `report` and `replay` do after a run.
    drop(SqliteReporter::new(&db).expect("reopen"));
    {
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("open read-only");
        let session: String = conn
            .query_row(
                "SELECT value FROM session_metadata WHERE key = 'session'",
                [],
                |row| row.get(0),
            )
            .expect("read the session key");
        assert_eq!(session, "s1");
    }
    assert!(side_files(&db).is_empty(), "{:?}", side_files(&db));
}

/// Taking the mode as found cuts both ways: an opener that arrives
/// while a session is running must not take the database out of WAL
/// mode under its writer.
#[test]
fn new_leaves_a_live_session_in_wal_mode() {
    let sb = Sandbox::new("live");
    let db = sb.db();
    let mut writer = SqliteReporter::open_live(&db).expect("open live");
    writer.record_session("s1").unwrap();
    {
        let mut other = SqliteReporter::new(&db).expect("second opener");
        other
            .set_session_metadata("s1", "note", "written beside the live writer")
            .unwrap();
    }
    assert_eq!(header_mode(&db), WAL);
    writer
        .set_session_metadata("s1", "after", "the writer still writes")
        .unwrap();
    writer.consolidate_wal();
    drop(writer);
    assert_eq!(header_mode(&db), ROLLBACK);
    assert!(side_files(&db).is_empty(), "{:?}", side_files(&db));
}
