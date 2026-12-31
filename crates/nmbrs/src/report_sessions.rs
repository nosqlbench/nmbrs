// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The sessions one render reads, and the directory it writes into
//! (SRD-116 §13, SRD-64 `--out`).
//!
//! A render into a session's own directory reads that session's db
//! where it is. A render with `--out` reads no session where it is:
//! each db is copied, with its write-ahead log when it has one, and
//! the render reads the copies. Opening a db that was written in WAL
//! mode creates files beside it even for a reader, so a copy is the
//! only reading that leaves a session's directory as it was.
//!
//! Several sessions are read together as one store: every series of
//! every session, each its own session's ([`crate::sessions_view`]). What
//! each session recorded about itself (its params, its Run Details) is
//! read from its own copy.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::report_inputs::{open_read_only, session_params};
use crate::sessions_view::{self, SessionName};

/// The working directories of the snapshots that are held, for
/// [`exit`]: ending the process drops nothing.
static HELD: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// End the process with `code`, after removing the working copies of
/// every snapshot that is held.
///
/// The report commands leave this way where they refuse or fail, so
/// that a session's copies never outlive the command that made them.
pub(crate) fn exit(code: i32) -> ! {
    let held = HELD
        .lock()
        .map(|mut held| std::mem::take(&mut *held))
        .unwrap_or_default();
    for dir in &held {
        remove(dir);
    }
    std::process::exit(code)
}

/// Remove a snapshot's working directory, and say so where it cannot
/// be.
fn remove(dir: &Path) {
    if dir.exists()
        && let Err(e) = std::fs::remove_dir_all(dir)
    {
        eprintln!(
            "nmbrs report: could not remove the working copies at {}: {e}",
            dir.display()
        );
    }
}

/// Private copies of the sessions a render reads.
///
/// The copies live in a directory of their own under the temp dir,
/// which is removed when the snapshot is dropped, and by [`exit`] where
/// a command ends the process instead.
pub(crate) struct Snapshot {
    /// The directory the copies are in.
    dir: PathBuf,
    /// The db every renderer reads: the one session's copy, or the
    /// view of the several.
    pub render_db: PathBuf,
    /// Each session's own copy, in the order the sessions were given.
    pub session_dbs: Vec<PathBuf>,
    /// The name each session reads under in the view of several
    /// (SRD-116 §13). Empty for one session, which is read as it
    /// recorded itself.
    pub names: Vec<SessionName>,
}

impl Snapshot {
    /// Copy `dbs` and, when there are several, build the view of them.
    ///
    /// A session that reads under another name than it recorded,
    /// because one given before it has that id, is named on stderr.
    pub(crate) fn take(dbs: &[PathBuf]) -> Result<Self, String> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if dbs.is_empty() {
            return Err("no session to render".into());
        }
        for db in dbs {
            if !db.is_file() {
                return Err(format!("no metrics db at '{}'", db.display()));
            }
        }
        let dir = std::env::temp_dir().join(format!(
            "nmbrs_report_{}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        if let Ok(mut held) = HELD.lock() {
            held.push(dir.clone());
        }
        let mut snapshot = Self {
            render_db: PathBuf::new(),
            session_dbs: Vec::new(),
            names: Vec::new(),
            dir,
        };
        match snapshot.fill(dbs) {
            Ok(()) => Ok(snapshot),
            Err(e) => {
                snapshot.discard();
                Err(e)
            }
        }
    }

    fn fill(&mut self, dbs: &[PathBuf]) -> Result<(), String> {
        for (n, db) in dbs.iter().enumerate() {
            // Each copy is `metrics.db` in a directory of its own, the
            // shape of a session directory, which is what a renderer
            // that looks beside its db expects to find.
            let own = self.dir.join(format!("session_{}", n + 1));
            std::fs::create_dir_all(&own)
                .map_err(|e| format!("create '{}': {e}", own.display()))?;
            let copy = own.join("metrics.db");
            copy_file(db, &copy)?;
            // A log that holds writes not yet folded into the db is
            // part of the session's data, and sqlite reads it from
            // beside the copy as it would from beside the original.
            let wal = with_suffix(db, "-wal");
            if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
                copy_file(&wal, &with_suffix(&copy, "-wal"))?;
            }
            // The copy is brought to the layout this build writes,
            // whichever layout the session was recorded in. It is the
            // copy that changes: a recorded session's own store is
            // never converted (SRD-77 §Invariants, 6).
            nmbrs_metrics::reporters::sqlite::SqliteReporter::open_working_copy(&copy)
                .map_err(|e| format!("open the copy of '{}': {e}", db.display()))?;
            self.session_dbs.push(copy);
        }
        if let [only] = self.session_dbs.as_slice() {
            self.render_db = only.clone();
            return Ok(());
        }
        let view = self.dir.join("view");
        std::fs::create_dir_all(&view).map_err(|e| format!("create '{}': {e}", view.display()))?;
        self.render_db = view.join("metrics.db");
        self.names = sessions_view::write(&self.render_db, &self.session_dbs)
            .map_err(|e| format!("read the sessions together: {e}"))?;
        for session in self.names.iter().filter(|s| s.renamed()) {
            eprintln!(
                "nmbrs report: session `{}` of '{}' reads as `{}`: a session given before it \
                 has that id",
                session.recorded,
                dbs[session.input].display(),
                session.name,
            );
        }
        Ok(())
    }

    /// The name the session of the `input`th db reads under, where the
    /// view gives its sessions names and that db has one.
    ///
    /// `recorded` is the id the db says is its session's. A db that
    /// names its session otherwise than its series do reads under the
    /// one name its series have.
    pub(crate) fn name_of(&self, input: usize, recorded: &str) -> Option<&str> {
        let mut own = self.names.iter().filter(|s| s.input == input);
        if let Some(named) = own.clone().find(|s| s.recorded == recorded) {
            return Some(&named.name);
        }
        let first = own.next()?;
        own.all(|other| other.name == first.name)
            .then_some(first.name.as_str())
    }

    /// The name each session reads under in the view, in the order the
    /// sessions were given: what Run Details shows for it. `None` for
    /// a session the view gives no name, as when only one is read.
    pub(crate) fn names_in_order(&self) -> Vec<Option<String>> {
        self.session_dbs
            .iter()
            .enumerate()
            .map(|(input, db)| {
                let recorded = open_read_only(db)
                    .ok()
                    .and_then(|conn| {
                        nmbrs_metrics::reporters::sqlite::latest_execution_metadata_value(
                            &conn, "session",
                        )
                    })
                    .unwrap_or_default();
                self.name_of(input, &recorded).map(str::to_string)
            })
            .collect()
    }

    /// Remove the copies.
    pub(crate) fn discard(&self) {
        remove(&self.dir);
        if let Ok(mut held) = HELD.lock() {
            held.retain(|dir| dir != &self.dir);
        }
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        self.discard();
    }
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("copy '{}' to '{}': {e}", from.display(), to.display()))
}

/// `path` with `suffix` appended to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The params several sessions recorded, read together.
pub(crate) struct ParamsAcross {
    /// Params whose recorded values disagree: each session's value,
    /// in the order the sessions were given (`None` where a session
    /// recorded none).
    pub differing: BTreeMap<String, Vec<Option<String>>>,
}

impl ParamsAcross {
    /// Read each session's recorded params and compare them.
    pub(crate) fn read(session_dbs: &[PathBuf]) -> Result<Self, String> {
        let mut recorded: Vec<HashMap<String, String>> = Vec::new();
        for db in session_dbs {
            recorded.push(session_params(&open_read_only(db)?));
        }
        let mut names: Vec<&String> = recorded.iter().flat_map(|r| r.keys()).collect();
        names.sort_unstable();
        names.dedup();
        let mut differing = BTreeMap::new();
        for name in names {
            let values: Vec<Option<String>> =
                recorded.iter().map(|r| r.get(name).cloned()).collect();
            if values.iter().any(|v| v != &values[0]) {
                differing.insert(name.clone(), values);
            }
        }
        Ok(Self { differing })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session db holding one gauge sample, written the way a run
    /// writes it.
    fn session_db(
        dir: &Path,
        name: &str,
        labels: &[(&str, &str)],
        params: &[(&str, &str)],
    ) -> PathBuf {
        use nmbrs_metrics::labels::Labels;
        use nmbrs_metrics::reporters::sqlite::SqliteReporter;
        use nmbrs_metrics::scheduler::Reporter;
        use nmbrs_metrics::snapshot::MetricSet;
        use std::time::{Duration, Instant};

        let own = dir.join(name);
        std::fs::create_dir_all(&own).unwrap();
        let db = own.join("metrics.db");
        let mut reporter = SqliteReporter::new(&db).unwrap();
        for (key, value) in params {
            reporter.set_execution_metadata(name, 1, &format!("param.{key}"), value);
        }
        let mut set = MetricSet::new(Duration::from_secs(1));
        let mut all = Labels::of("session", name);
        for (key, value) in labels {
            all = all.with(*key, *value);
        }
        set.insert_gauge("peak", all, 1.0, Instant::now());
        reporter.report(&set);
        reporter.flush();
        db
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nmbrs-report-sessions-{label}-{}",
            crate::scratch_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What a directory holds, by name.
    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn one_session_is_read_from_a_copy_and_its_directory_is_left_as_it_was() {
        let dir = scratch("one");
        let db = session_db(&dir, "a", &[("dataset", "small")], &[]);
        let before = listing(db.parent().unwrap());

        let snapshot = Snapshot::take(std::slice::from_ref(&db)).unwrap();
        assert_ne!(snapshot.render_db, db);
        assert_eq!(
            snapshot.session_dbs,
            std::slice::from_ref(&snapshot.render_db)
        );
        let conn = open_read_only(&snapshot.render_db).unwrap();
        let samples: i64 = conn
            .query_row("SELECT count(*) FROM sample_value", [], |r| r.get(0))
            .unwrap();
        assert_eq!(samples, 1);
        drop(conn);

        assert_eq!(listing(db.parent().unwrap()), before);
        let copies = snapshot.dir.clone();
        snapshot.discard();
        assert!(!copies.exists());
    }

    #[test]
    fn several_sessions_are_read_as_one_view_and_each_keeps_its_own_copy() {
        let dir = scratch("several");
        let a = session_db(
            &dir,
            "a",
            &[("dataset", "small")],
            &[("dataset", "small"), ("k", "10")],
        );
        let b = session_db(
            &dir,
            "b",
            &[("dataset", "large")],
            &[("dataset", "large"), ("k", "10")],
        );

        let snapshot = Snapshot::take(&[a, b]).unwrap();
        assert_eq!(snapshot.session_dbs.len(), 2);
        let conn = open_read_only(&snapshot.render_db).unwrap();
        let series: i64 = conn
            .query_row(
                "SELECT count(*) FROM metric_instance WHERE spec LIKE 'peak%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(series, 2, "a label that differs keeps the sessions apart");
        drop(conn);

        // What the sessions disagree about is named with each one's
        // value; what they agree about is not.
        let params = ParamsAcross::read(&snapshot.session_dbs).unwrap();
        assert_eq!(
            params.differing,
            BTreeMap::from([(
                "dataset".to_string(),
                vec![Some("small".to_string()), Some("large".to_string())]
            )])
        );
        snapshot.discard();
    }

    #[test]
    fn a_missing_db_is_named() {
        let dir = scratch("missing");
        let error = Snapshot::take(&[dir.join("none/metrics.db")])
            .err()
            .unwrap();
        assert!(error.contains("no metrics db at"), "{error}");
    }
}
