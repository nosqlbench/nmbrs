// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A session whose store was recorded in the earlier layout is not
//! recorded into (SRD-77 §Invariants, 6).
//!
//! Each test seeds a session with `nmbrs run` in a sandbox, puts a
//! store in the earlier layout in the place of the session's own, and
//! asks for the session again with `refine` or with `resume`. The
//! request is refused before anything is written: the message says to
//! start a new session, the store's bytes are what they were, and the
//! session's folder holds the files it held.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const WORKLOAD: &str = r#"
scenarios:
  default: [emit]
phases:
  emit:
    adapter: stdout
    cycles: 1
    ops:
      out:
        stmt: "row"
"#;

/// A sandbox directory with one seeded session under `sessions/latest`.
struct Sandbox {
    dir: tempfile::TempDir,
    workload: PathBuf,
}

impl Sandbox {
    fn seeded() -> Self {
        let dir = tempfile::tempdir().expect("create sandbox tmpdir");
        let workload = dir.path().join("wkl.yaml");
        std::fs::write(&workload, WORKLOAD).expect("write workload yaml");
        let sandbox = Self { dir, workload };
        let (stderr, ok) = sandbox.invoke("run", &[]);
        assert!(ok, "the seeding run failed: {stderr}");
        sandbox
    }

    /// Spawn `nmbrs <verb> [args] workload=<path>` with the sandbox as
    /// its working directory, so `sessions/latest` is the sandbox's.
    fn invoke(&self, verb: &str, extra: &[&str]) -> (String, bool) {
        let output = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
            .env("HOME", "/nonexistent")
            .current_dir(self.dir.path())
            .arg(verb)
            .args(extra)
            .arg(format!("workload={}", self.workload.display()))
            .arg("tui=off")
            .output()
            .expect("nmbrs spawn");
        (
            String::from_utf8_lossy(&output.stderr).to_string(),
            output.status.success(),
        )
    }

    /// The seeded session's folder, with the `latest` link followed.
    fn session_dir(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path().join("sessions").join("latest"))
            .expect("the seeded session's folder")
    }

    /// Put a store in the earlier layout where the session's store is.
    /// The earlier layout keyed the session's key/value rows by key
    /// alone and stated level 4 once its read indexes were built.
    fn put_earlier_store(&self) -> PathBuf {
        let made = self.dir.path().join("earlier.db");
        {
            let conn = rusqlite::Connection::open(&made).expect("create the earlier store");
            conn.execute_batch(
                "CREATE TABLE session_metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO session_metadata (key, value) VALUES ('session', 'earlier');
                 PRAGMA user_version = 4;",
            )
            .expect("write the earlier store");
        }
        let store = self.session_dir().join("metrics.db");
        std::fs::copy(&made, &store).expect("put the earlier store in place");
        store
    }
}

fn file_names(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .expect("read the session's folder")
        .map(|entry| {
            entry
                .expect("a folder entry")
                .file_name()
                .to_string_lossy()
                .to_string()
        })
        .collect()
}

/// Ask for the seeded session again with `verb`, and check that the
/// request was refused with nothing written.
fn is_refused(verb: &str, extra: &[&str]) {
    let sandbox = Sandbox::seeded();
    let store = sandbox.put_earlier_store();
    let session_dir = sandbox.session_dir();
    let bytes_before = std::fs::read(&store).expect("read the store");
    let names_before = file_names(&session_dir);
    let log_before = std::fs::read(session_dir.join("session.log")).expect("read session.log");

    let (stderr, ok) = sandbox.invoke(verb, extra);

    assert!(!ok, "`{verb}` of an earlier-layout session ran: {stderr}");
    assert!(
        stderr.contains("was recorded in an earlier layout"),
        "the refusal does not say why: {stderr}"
    );
    assert!(
        stderr.contains("Start a new session"),
        "the refusal does not say what to do: {stderr}"
    );
    assert_eq!(
        std::fs::read(&store).expect("read the store"),
        bytes_before,
        "the store was written to"
    );
    assert_eq!(
        file_names(&session_dir),
        names_before,
        "a file was added to the session's folder, or taken from it"
    );
    assert_eq!(
        std::fs::read(session_dir.join("session.log")).expect("read session.log"),
        log_before,
        "the session's log was written to"
    );
}

#[test]
fn refine_of_an_earlier_layout_session_is_refused() {
    is_refused("refine", &[]);
}

#[test]
fn resume_of_an_earlier_layout_session_is_refused() {
    is_refused("run", &["--resume-latest"]);
}
