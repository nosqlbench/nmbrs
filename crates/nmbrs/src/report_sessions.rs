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
//! Several sessions are read together as one: their series are merged
//! into one db ([`crate::db_merge`]), and what each session recorded
//! about itself (its params, its Run Details) is read from its own
//! copy.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::db_merge;
use crate::report_inputs::{open_read_only, session_params};

/// Private copies of the sessions a render reads.
///
/// The copies live in a directory of their own under the temp dir,
/// which [`Snapshot::discard`] removes.
pub(crate) struct Snapshot {
    /// The directory the copies are in.
    dir: PathBuf,
    /// The db every renderer reads: the one session's copy, or the
    /// sessions' series merged.
    pub render_db: PathBuf,
    /// Each session's own copy, in the order the sessions were given.
    pub session_dbs: Vec<PathBuf>,
}

impl Snapshot {
    /// Copy `dbs` and, when there are several, merge their series.
    ///
    /// Several sessions that would not read together as written are
    /// refused here, with what to do about it.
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
        let mut snapshot = Self {
            render_db: PathBuf::new(),
            session_dbs: Vec::new(),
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
            // The copy is brought to the schema this build reads, as a
            // session's own db is when a render opens it. Here it is
            // the copy that changes.
            nmbrs_metrics::reporters::sqlite::SqliteReporter::new(&copy)
                .map_err(|e| format!("open the copy of '{}': {e}", db.display()))?;
            self.session_dbs.push(copy);
        }
        if let [only] = self.session_dbs.as_slice() {
            self.render_db = only.clone();
            return Ok(());
        }
        same_execution_where_series_meet(dbs, &self.session_dbs)?;
        let merged = self.dir.join("merged");
        std::fs::create_dir_all(&merged)
            .map_err(|e| format!("create '{}': {e}", merged.display()))?;
        self.render_db = merged.join("metrics.db");
        db_merge::merge_into(&self.render_db, &self.session_dbs)
            .map_err(|e| format!("merge the sessions: {e}"))
    }

    /// Remove the copies.
    pub(crate) fn discard(&self) {
        if self.dir.exists()
            && let Err(e) = std::fs::remove_dir_all(&self.dir)
        {
            eprintln!(
                "nmbrs report: could not remove the working copies at {}: {e}",
                self.dir.display()
            );
        }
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

/// Refuse sessions that recorded one series under different
/// executions.
///
/// A reader shows the newest execution of a series, which is right
/// within a session: a refined phase replaces its earlier run. Across
/// sessions it would show one session's series and drop the other's
/// with nothing said, since each session numbers its own executions.
/// Sessions that are told apart by a label never meet in one series,
/// and sessions whose series meet under the same execution number are
/// read together (repeated passes of one configuration).
fn same_execution_where_series_meet(named: &[PathBuf], copies: &[PathBuf]) -> Result<(), String> {
    // For each series, less the two labels that say which run wrote
    // it: the newest execution each session recorded it under.
    let mut seen: BTreeMap<String, Vec<(usize, i64)>> = BTreeMap::new();
    for (n, copy) in copies.iter().enumerate() {
        let conn = open_read_only(copy)?;
        let mut newest: HashMap<String, i64> = HashMap::new();
        let mut statement = conn
            .prepare("SELECT spec, exec_id FROM metric_instance")
            .map_err(|e| format!("read '{}': {e}", named[n].display()))?;
        let rows = statement
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| format!("read '{}': {e}", named[n].display()))?;
        for row in rows.flatten() {
            let series =
                db_merge::strip_label(&db_merge::strip_label(&row.0, "session"), "exec_id");
            let exec = newest.entry(series).or_insert(row.1);
            *exec = (*exec).max(row.1);
        }
        for (series, exec) in newest {
            seen.entry(series).or_default().push((n, exec));
        }
    }
    let clash = seen.iter().find_map(|(series, by_session)| {
        let (first, exec) = by_session.first()?;
        by_session
            .iter()
            .find(|(_, other)| other != exec)
            .map(|(second, other)| (series, *first, *exec, *second, *other))
    });
    match clash {
        None => Ok(()),
        Some((series, first, exec, second, other)) => Err(format!(
            "the sessions cannot be read together as they are: `{series}` was recorded by '{}' \
             under execution {exec} and by '{}' under execution {other}, and a reader shows only \
             the newest execution of a series. Give each session's series a label that tells the \
             sessions apart (a single-valued `for:` on the workload does it), or render them \
             separately",
            named[first].display(),
            named[second].display(),
        )),
    }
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
    fn several_sessions_are_merged_and_each_keeps_its_own_copy() {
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
