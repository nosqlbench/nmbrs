// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! SRD-93 A4 — what a completed run leaves on disk, end to end against
//! the real binary.
//!
//! A session that ended cleanly keeps its whole record in one file,
//! `metrics.db`, in rollback-journal mode. That has to hold after the
//! run's own end-of-run summary and report render, which open the
//! database again once the shutdown consolidation is over, and after
//! the commands a person runs on a kept session afterwards. If the
//! database were left in WAL mode, every later reader, a read-only one
//! included, would create `metrics.db-wal` and `metrics.db-shm` beside
//! it, so that reading a kept session would change its directory.
//!
//! The mode is read from the file's header, bytes 18 and 19 (the file
//! format write and read versions: 1 = rollback journal, 2 = WAL), so
//! that looking at it opens no connection.
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Header bytes for a database in rollback-journal mode.
const ROLLBACK: [u8; 2] = [1, 1];

/// A workload that ships with the crate and declares a `report:`
/// section, so the run renders summaries and a report after shutdown.
const WORKLOAD: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/examples/workloads/reports/structural_report_demo.yaml"
);

/// A directory of this test's own, removed on drop.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nmbrs-db-at-rest-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Run `nmbrs` with `args` from the sandbox root and require success.
fn nmbrs(sb: &Sandbox, args: &[&str]) {
    let out = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .args(args)
        .current_dir(&sb.root)
        .stdin(Stdio::null())
        .output()
        .expect("spawn nmbrs");
    assert!(
        out.status.success(),
        "nmbrs {args:?} failed ({}):\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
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

/// Require that `db` is one self-contained rollback-mode file.
fn assert_at_rest(db: &Path, after: &str) {
    assert_eq!(
        header_mode(db),
        ROLLBACK,
        "{after}: the db must be in rollback-journal mode"
    );
    assert!(
        side_files(db).is_empty(),
        "{after}: files left beside the db: {:?}",
        side_files(db)
    );
}

#[test]
fn a_completed_run_leaves_one_rollback_mode_file_and_reading_it_adds_nothing() {
    let sb = Sandbox::new("run");
    let session = sb.session();
    let session_arg = session.to_string_lossy().to_string();
    let workload_arg = format!("workload={WORKLOAD}");
    let db = session.join("metrics.db");
    let db_arg = db.to_string_lossy().to_string();

    nmbrs(
        &sb,
        &[
            "run",
            &workload_arg,
            "tui=off",
            "--session",
            "new",
            "--session-path",
            &session_arg,
        ],
    );
    assert!(db.exists(), "the run wrote no metrics.db");
    assert_at_rest(&db, "after the run");

    // A read-only reader, as any outside tool is.
    {
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("open the db read-only");
        let executions: i64 = conn
            .query_row("SELECT COUNT(*) FROM executions", [], |row| row.get(0))
            .expect("count executions");
        assert!(executions >= 1, "the run recorded no execution");
    }
    assert_at_rest(&db, "after a read-only reader");

    // The commands a person runs on a kept session.
    nmbrs(
        &sb,
        &["report", "all", "--session", &session_arg, &workload_arg],
    );
    assert_at_rest(&db, "after `nmbrs report all`");

    nmbrs(&sb, &["replay", "--db", &db_arg, "--plain"]);
    assert_at_rest(&db, "after `nmbrs replay`");
}
