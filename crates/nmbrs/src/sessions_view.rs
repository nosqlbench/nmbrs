// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The view of several sessions' metrics as one store (SRD-116 §13).
//!
//! Given the metrics dbs of N sessions, [`write()`] writes one db that
//! holds every series of every session, each as its session recorded
//! it: all of its labels, `session` among them. No series of
//! one session is joined to a series of another. A query over the view
//! therefore aggregates over sessions as it does over any other
//! dimension (`avg(x) by (k)` is the mean over the sessions read), and
//! itemizes them by `session` or by any label the workload gave its
//! run. The view has the same shape for one session and for several.
//!
//! ## Why one db and not ATTACH and views?
//!
//! SQLite ATTACH + UNION ALL views works for read-only cross-db reads,
//! but the readers' queries assume `metric_instance.id` is a stable
//! identity that joins to `sample_value.instance_id`. Bridging ids
//! across attached dbs would require rewriting every query. One db
//! keeps the reader code unchanged.
//!
//! ## A session's name
//!
//! A session's series carry its id as their `session` label, and its
//! execution and phase rows are keyed by it. Sessions that recorded the
//! same id are still two sessions: [`names`] gives each later one a
//! name of its own, and the merge writes that name wherever the session
//! is named. A series that recorded no session at all is given its
//! db's, so that every series of the view has the dimension.
//! [`write()`] names the sessions and says what it named them.
//!
//! ## What the view holds
//!
//! The series of every session (instances, their labels and samples),
//! and every session's executions and phase outcomes, each under its
//! session's name. Nothing one session recorded is written over what
//! another did.
//!
//! What the view does not itemize yet is the first session's alone, as
//! its db had it: stored report items and execution metadata,
//! exemplars, phase errors and lifecycle events. `session_metadata` is
//! keyed by nothing but its key, so it cannot hold two sessions'
//! values: the first session's stand, and a later session adds only
//! the keys the view does not have.
//!
//! TODO(SRD-116 §13): carry the tables that are keyed by session
//! (`execution_metadata`, `phase_errors`, `instance_scope_event`) and
//! by series (`exemplar`) for every session, under its name in the
//! view. `session_metadata` needs a session in its key first; what it
//! holds for a session (its id, the origin of its clock) is that
//! session's fact, and the view has one slot for it.
//!
//! ## API
//!
//! [`write()`] takes a non-empty list of session dbs and the path to
//! write the view to, and returns the name each session reads under. The dbs are attached where they are, so a caller hands it
//! copies ([`crate::report_sessions::Snapshot`] makes them).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use nmbrs_metrics::labels::Labels;
use rusqlite::{Connection, params};

mod names;
#[cfg(test)]
mod tests;

use names::Names;
pub use names::SessionName;

/// Write the view of `inputs` to the db file `target`, which is
/// written anew, and return the name each session reads under.
///
/// Algorithm:
/// 1. Copy `inputs[0]` to `target`: this brings the schema, and the
///    first session's rows as they are.
/// 2. Name the first session's sessions (they keep their ids), and
///    give its series that recorded no session the db's name.
/// 3. For each remaining input, ATTACH it and:
///    a. name its sessions, apart from every session before it;
///    b. bring its executions, under those names;
///    c. bring each series as a series of its own, with its labels
///       and its samples, its `session` label being its session's name;
///    d. bring its phase outcomes, whose start and end times a report
///       reads (SRD-116 §15), under those names;
///    e. bring the `session_metadata` keys the view does not have. A
///       key it has keeps the value of the first session that gave it.
// The numbered/lettered ASCII outline in the doc above is a deliberate
// multi-level list; clippy's markdown heuristic mis-measures the nested
// continuation indent, so the lint is silenced here.
#[allow(clippy::doc_overindented_list_items)]
pub fn write(target: &Path, inputs: &[PathBuf]) -> Result<Vec<SessionName>, String> {
    let Some(first) = inputs.first() else {
        return Err("at least one session db is required".to_string());
    };
    // Step 1: byte-copy the first input.
    std::fs::copy(first, target)
        .map_err(|e| format!("copy '{}' → '{}': {e}", first.display(), target.display()))?;

    let conn = Connection::open(target).map_err(|e| format!("open the sessions' view: {e}"))?;

    // The view is a disposable working file: it is read once by the
    // renderer and never recovered after a crash, so durability buys
    // nothing here while costing an fsync per statement.
    let _ = conn.pragma_update(None, "synchronous", "OFF");

    let mut names = Names::default();
    let mut assigned: Vec<SessionName> = Vec::new();
    let mut record = |input: usize, own: BTreeMap<String, String>| {
        assigned.extend(own.into_iter().map(|(recorded, name)| SessionName {
            input,
            recorded,
            name,
        }));
    };

    // Step 2: the first input's sessions.
    let own =
        adopt_first(&conn, &mut names).map_err(|e| format!("read '{}': {e}", first.display()))?;
    record(0, own);

    // Step 3: each remaining input.
    for (n, src_path) in inputs.iter().enumerate().skip(1) {
        let own = add_session(&conn, src_path, &mut names)
            .map_err(|e| format!("read '{}': {e}", src_path.display()))?;
        record(n, own);
    }
    Ok(assigned)
}

/// One series of a session db, as it is stored.
struct Instance {
    id: i64,
    /// The family's name and type.
    family: String,
    kind: String,
    spec: String,
    exec_id: i64,
    /// Its label rows, `__name__` among them.
    labels: Vec<(String, String)>,
    /// The session it recorded: its `session` label, or its `session`
    /// column where it has no such label. Empty when it has neither.
    recorded: String,
}

impl Instance {
    /// Whether the series already carries `name` as its `session`
    /// label.
    fn carries(&self, name: &str) -> bool {
        self.labels
            .iter()
            .any(|(key, value)| key == "session" && value == name)
    }

    /// The series' spec and label rows with `name` as its `session`
    /// label.
    fn named(&self, name: &str) -> (String, Vec<(String, String)>) {
        let mut labels = Labels::empty();
        for (key, value) in &self.labels {
            labels = labels.with(key.as_str(), value.as_str());
        }
        let labels = labels
            .with("session", name)
            .with("__name__", self.family.as_str());
        let spec = labels.to_canonical_spec(&self.family);
        let rows = labels
            .sorted_pairs()
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        (spec, rows)
    }
}

/// `sqlite`'s error as this module's.
fn sql<T>(result: rusqlite::Result<T>) -> Result<T, String> {
    result.map_err(|e| e.to_string())
}

/// Every series of the db `schema` names (`main`, or an attached db).
fn instances(conn: &Connection, schema: &str) -> Result<Vec<Instance>, String> {
    // The label rows of every instance. A db from before labels were
    // stored as rows has none, and its labels are read from the spec.
    let mut rows_of: HashMap<i64, Vec<(String, String)>> = HashMap::new();
    if sql(has_column(conn, schema, "instance_label", "key"))? {
        let mut statement = sql(conn.prepare(&format!(
            "SELECT instance_id, key, value FROM {schema}.instance_label"
        )))?;
        let rows = sql(statement.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }))?;
        for row in rows {
            let (id, key, value) = sql(row)?;
            rows_of.entry(id).or_default().push((key, value));
        }
    }

    let owner = if sql(has_column(conn, schema, "metric_instance", "exec_id"))? {
        "mi.session, mi.exec_id"
    } else {
        "'', 0"
    };
    let mut statement = sql(conn.prepare(&format!(
        "SELECT mi.id, mi.spec, mf.name, mf.type, {owner} \
         FROM {schema}.metric_instance mi \
         JOIN {schema}.metric_family mf ON mi.family_id = mf.id \
         ORDER BY mi.id"
    )))?;
    let rows = sql(statement.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, i64>(5)?,
        ))
    }))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, spec, family, kind, session, exec_id) = sql(row)?;
        let labels = rows_of
            .remove(&id)
            .unwrap_or_else(|| spec_labels(&spec, &family));
        let recorded = labels
            .iter()
            .find(|(key, value)| key == "session" && !value.is_empty())
            .map(|(_, value)| value.clone())
            .unwrap_or(session);
        out.push(Instance {
            id,
            family,
            kind,
            spec,
            exec_id,
            labels,
            recorded,
        });
    }
    Ok(out)
}

/// The labels a spec text says, with the family's name as `__name__`:
/// what a db that stored no label rows has of a series' labels.
fn spec_labels(spec: &str, family: &str) -> Vec<(String, String)> {
    let inner = match (spec.find('{'), spec.rfind('}')) {
        (Some(open), Some(close)) if close > open => &spec[open + 1..close],
        _ => "",
    };
    let mut labels = nmbrs_metrics::queryapi::sqlite::parse_labels_spec(inner);
    labels.retain(|(key, _)| key != "__name__");
    labels.push(("__name__".to_string(), family.to_string()));
    labels
}

/// The sessions the db `schema` names in its execution and phase rows.
fn sessions_named(conn: &Connection, schema: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    for table in ["executions", "phase_outcomes"] {
        if !sql(has_column(conn, schema, table, "session"))? {
            continue;
        }
        let mut statement =
            sql(conn.prepare(&format!("SELECT DISTINCT session FROM {schema}.{table}")))?;
        let rows = sql(statement.query_map([], |r| r.get::<_, String>(0)))?;
        for row in rows {
            out.insert(sql(row)?);
        }
    }
    Ok(out)
}

/// The execution a series is recorded under, present before the series
/// is: the writer's own guard (`SqliteReporter::upsert_instance`), for
/// a series whose execution row its db never wrote.
fn ensure_execution(conn: &Connection, session: &str, exec_id: i64) -> Result<(), String> {
    sql(conn.execute(
        "INSERT OR IGNORE INTO main.executions (session, exec_id, verb, started_at_nanos) \
         VALUES (?1, ?2, 'pending', 0)",
        params![session, exec_id],
    ))
    .map(|_| ())
}

/// Name the sessions of the first input, which is the view as it
/// stands, and give each of its series that does not carry its
/// session's name as a label that label.
///
/// The first input's sessions keep their ids, so the series this
/// touches are the ones that recorded no `session` label.
fn adopt_first(conn: &Connection, names: &mut Names) -> Result<BTreeMap<String, String>, String> {
    let list = instances(conn, "main")?;
    let mut recorded: BTreeSet<String> = list.iter().map(|i| i.recorded.clone()).collect();
    recorded.extend(sessions_named(conn, "main")?);
    let own = names.assign(&recorded);

    let owned = sql(has_column(conn, "main", "metric_instance", "exec_id"))?;
    let tx = sql(conn.unchecked_transaction())?;
    for instance in &list {
        let name = &own[&instance.recorded];
        if instance.carries(name) {
            continue;
        }
        let (spec, labels) = instance.named(name);
        if owned {
            ensure_execution(conn, name, instance.exec_id)?;
            sql(conn.execute(
                "UPDATE main.metric_instance SET spec = ?1, session = ?2 WHERE id = ?3",
                params![spec, name, instance.id],
            ))?;
        } else {
            sql(conn.execute(
                "UPDATE main.metric_instance SET spec = ?1 WHERE id = ?2",
                params![spec, instance.id],
            ))?;
        }
        for (key, value) in &labels {
            sql(conn.execute(
                "INSERT OR REPLACE INTO main.instance_label (instance_id, key, value) \
                 VALUES (?1, ?2, ?3)",
                params![instance.id, key, value],
            ))?;
        }
    }
    sql(tx.commit())?;
    Ok(own)
}

/// The columns of a sample row that every db has.
const SAMPLE_COLUMNS: &str = "timestamp_ms, interval_ms, count, sum, min, max, mean, stddev, \
                              p50, p75, p90, p95, p98, p99, p999";

/// Bring the sessions of one more db into the view `merged` is open
/// on.
fn add_session(
    merged: &Connection,
    src_path: &Path,
    names: &mut Names,
) -> Result<BTreeMap<String, String>, String> {
    sql(merged.execute(
        "ATTACH DATABASE ? AS src",
        params![src_path.to_string_lossy().as_ref()],
    ))?;
    // Every insert below runs in ONE transaction: the sample copy alone
    // is a row per sample, and one durable write each made a two-db
    // merge read as a hang.
    //
    // The transaction is opened AFTER `ATTACH` and committed BEFORE
    // `DETACH`: SQLite rejects both statements inside a transaction. On
    // an error return the guard drops and rolls back, and `src` stays
    // attached to a connection whose file the caller abandons.
    let tx = sql(merged.unchecked_transaction())?;

    // Families the view does not have yet (UNIQUE(name, type)).
    sql(merged.execute(
        "INSERT OR IGNORE INTO main.metric_family (name, type, unit, help) \
         SELECT name, type, unit, help FROM src.metric_family",
        [],
    ))?;

    // Step a: this input's sessions, named apart from every one before.
    let list = instances(merged, "src")?;
    let mut recorded: BTreeSet<String> = list.iter().map(|i| i.recorded.clone()).collect();
    recorded.extend(sessions_named(merged, "src")?);
    let own = names.assign(&recorded);

    // An instance belongs to the execution that recorded it (SRD-77):
    // its `session` and `exec_id` columns reference an `executions`
    // row, which the schema requires. A db from before those columns
    // existed has neither.
    let owned = sql(has_column(merged, "main", "metric_instance", "exec_id"))?
        && sql(has_column(merged, "src", "metric_instance", "exec_id"))?;

    // Step b: its executions, each under its session's name.
    if owned {
        for (was, name) in &own {
            sql(merged.execute(
                "INSERT OR IGNORE INTO main.executions \
                 (session, exec_id, verb, scope, started_at_nanos, ended_at_nanos, disposition) \
                 SELECT ?1, exec_id, verb, scope, started_at_nanos, ended_at_nanos, disposition \
                 FROM src.executions WHERE session = ?2",
                params![name, was],
            ))?;
        }
    }

    // Step c: each series, as a series of its own.
    sql(merged.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS merge_remap \
         (src_id INTEGER PRIMARY KEY, new_id INTEGER NOT NULL); \
         DELETE FROM temp.merge_remap;",
    ))?;
    {
        let mut insert = sql(merged.prepare(if owned {
            "INSERT INTO main.metric_instance (family_id, spec, session, exec_id) \
             VALUES (\
               (SELECT id FROM main.metric_family WHERE name = ?1 AND type = ?2), \
               ?3, ?4, ?5)"
        } else {
            "INSERT INTO main.metric_instance (family_id, spec) \
             VALUES (\
               (SELECT id FROM main.metric_family WHERE name = ?1 AND type = ?2), \
               ?3)"
        }))?;
        let mut label = sql(merged.prepare(
            "INSERT INTO main.instance_label (instance_id, key, value) VALUES (?1, ?2, ?3)",
        ))?;
        let mut remap =
            sql(merged.prepare("INSERT INTO temp.merge_remap (src_id, new_id) VALUES (?1, ?2)"))?;
        for instance in list {
            let name = &own[&instance.recorded];
            let (spec, labels) = if instance.carries(name) {
                (instance.spec.clone(), instance.labels.clone())
            } else {
                instance.named(name)
            };
            let inserted = if owned {
                ensure_execution(merged, name, instance.exec_id)?;
                insert.execute(params![
                    instance.family,
                    instance.kind,
                    spec,
                    name,
                    instance.exec_id
                ])
            } else {
                insert.execute(params![instance.family, instance.kind, spec])
            };
            // The spec is a series' identity, and every series of the
            // view carries a session name no other session has. One
            // that is already there is a db whose own rows disagree.
            inserted.map_err(|e| {
                format!("series `{spec}` could not be added to the sessions read together: {e}")
            })?;
            let new_id = merged.last_insert_rowid();
            for (key, value) in &labels {
                sql(label.execute(params![new_id, key, value]))?;
            }
            sql(remap.execute(params![instance.id, new_id]))?;
        }
    }

    // Its samples, each under its series' row in the view.
    let created = sql(has_column(merged, "main", "sample_value", "created_ms"))?
        && sql(has_column(merged, "src", "sample_value", "created_ms"))?;
    let columns = if created {
        format!("{SAMPLE_COLUMNS}, created_ms")
    } else {
        SAMPLE_COLUMNS.to_string()
    };
    sql(merged.execute(
        &format!(
            "INSERT INTO main.sample_value (instance_id, {columns}) \
             SELECT r.new_id, {columns} \
             FROM src.sample_value sv JOIN temp.merge_remap r ON r.src_id = sv.instance_id"
        ),
        [],
    ))?;

    // Step d: phase outcomes, when each phase of the source started and
    // ended, which a report reads as its phase times (SRD-116 §15). A
    // row is keyed by its session and execution, so two sessions' rows
    // stand side by side. A db from before the times were stored has
    // none to bring.
    if sql(has_column(
        merged,
        "main",
        "phase_outcomes",
        "ended_at_nanos",
    ))? && sql(has_column(
        merged,
        "src",
        "phase_outcomes",
        "ended_at_nanos",
    ))? {
        for (was, name) in &own {
            sql(merged.execute(
                "INSERT OR IGNORE INTO main.phase_outcomes \
                 (session, exec_id, phase_name, phase_labels, status, duration_secs, \
                  started_at_nanos, ended_at_nanos) \
                 SELECT ?1, exec_id, phase_name, phase_labels, status, duration_secs, \
                        started_at_nanos, ended_at_nanos \
                 FROM src.phase_outcomes WHERE session = ?2",
                params![name, was],
            ))?;
        }
    }

    // Step e: session_metadata, the keys the view does not have. The
    // table has no session in its key, so one session's value is never
    // put where another's is.
    sql(merged.execute(
        "INSERT OR IGNORE INTO main.session_metadata (key, value) \
         SELECT key, value FROM src.session_metadata",
        [],
    ))?;

    sql(tx.commit())?;
    sql(merged.execute("DETACH DATABASE src", []))?;
    Ok(own)
}

/// Whether `table` of the db `schema` has the column `column`. A table
/// the db does not have has no columns.
fn has_column(
    conn: &Connection,
    schema: &str,
    table: &str,
    column: &str,
) -> rusqlite::Result<bool> {
    let mut statement = conn.prepare(&format!("PRAGMA {schema}.table_info({table})"))?;
    let names = statement.query_map([], |r| r.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}
