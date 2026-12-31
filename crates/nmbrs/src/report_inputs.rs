// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a report's declaration comes from when it is rendered after
//! the run: the workload file as the session ran it, or what the
//! session stored of it.
//!
//! A report is about a session, so whatever in it depends on a param
//! (`{table}` in a query, `{dataset}` in a title) is filled with the
//! value the session ran with. That holds whichever way the report
//! is reached: from the session alone, or from a workload file whose
//! `report:` block has been edited since.

use std::collections::HashMap;
use std::path::Path;

use nmbrs_metrics::reporters::sqlite::{
    latest_execution_metadata_like, latest_execution_metadata_value,
};
use nmbrs_workload::model::Workload;
use nmbrs_workload::report::{Document, ReferenceSeries, document, reference};

/// A connection that cannot write to the session it reads.
pub(crate) fn open_read_only(db_path: &Path) -> Result<rusqlite::Connection, String> {
    rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("open '{}': {e}", db_path.display()))
}

/// The params the session's latest execution recorded, by name.
pub(crate) fn session_params(conn: &rusqlite::Connection) -> HashMap<String, String> {
    latest_execution_metadata_like(conn, "param.%")
        .into_iter()
        .filter_map(|(k, v)| k.strip_prefix("param.").map(|name| (name.to_string(), v)))
        .collect()
}

/// The `key=value` words of a command line that are workload params.
///
/// `workload=` is the workload itself, and a word that opens with
/// `--` is a flag. Anything else of the shape `name=value`, the name
/// an identifier, is a param: the same reading `nmbrs run` gives it.
pub(crate) fn cli_params(args: &[String]) -> HashMap<String, String> {
    args.iter()
        .filter(|a| !a.starts_with("--"))
        .filter_map(|a| a.split_once('='))
        .filter(|(key, _)| {
            *key != "workload"
                && !key.is_empty()
                && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Load a workload as a session ran it.
///
/// `load` loads the workload with the params it is given. Each param
/// takes, in rising precedence: the workload's own default, the
/// value the session recorded for it, and a value given on this
/// command line. A recorded param the workload no longer declares is
/// left out; it has nothing there to fill.
pub(crate) fn with_session_params(
    recorded: &HashMap<String, String>,
    cli: &HashMap<String, String>,
    load: impl Fn(&HashMap<String, String>) -> Result<Workload, String>,
) -> Result<Workload, String> {
    let declared = load(cli)?;
    let mut params = cli.clone();
    for (name, value) in recorded {
        if cli.contains_key(name) {
            continue;
        }
        if declared.params.get(name).is_some_and(|d| d != value) {
            params.insert(name.clone(), value.clone());
        }
    }
    if params.len() == cli.len() {
        return Ok(declared);
    }
    load(&params).map_err(|e| format!("with the params the session recorded: {e}"))
}

/// Load the workload at `path` as the session at `db_path` ran it
/// ([`with_session_params`]).
///
/// With no session to read (`db_path` is `None`, or names no file)
/// the workload is the file with the command line's params.
pub(crate) fn load_workload_for_session(
    path: &Path,
    db_path: Option<&Path>,
    cli: &HashMap<String, String>,
) -> Result<Workload, String> {
    let recorded = match db_path.filter(|p| p.exists()) {
        Some(db_path) => session_params(&open_read_only(db_path)?),
        None => HashMap::new(),
    };
    with_session_params(&recorded, cli, |params| {
        nmbrs_runtime::runner::load_bound_workload_from_path(path, params)
    })
    .map_err(|e| format!("'{}': {e}", path.display()))
}

/// The reference series the session stored with its report
/// (SRD-116 §12). A session that stored none has none.
pub(crate) fn stored_reference(db_path: &Path) -> Result<Vec<ReferenceSeries>, String> {
    let conn = open_read_only(db_path)?;
    match latest_execution_metadata_value(&conn, reference::STORED_KEY) {
        Some(text) => reference::parse_reference(&text)
            .map_err(|e| format!("the session's stored reference: {e}")),
        None => Ok(Vec::new()),
    }
}

/// The views the session stored with its report (SRD-113): what each
/// `@<view>` of a stored item stands for. A session that stored none
/// has none.
pub(crate) fn stored_views(db_path: &Path) -> Result<nmbrs_workload::report::ViewSet, String> {
    let conn = open_read_only(db_path)?;
    match latest_execution_metadata_value(&conn, nmbrs_workload::report::views::STORED_KEY) {
        Some(text) => nmbrs_workload::report::views::from_stored(&text),
        None => Ok(Default::default()),
    }
}

/// The document the session stored with its report (SRD-116 §1). A
/// session that stored none renders as the default document.
pub(crate) fn stored_document(db_path: &Path) -> Result<Document, String> {
    let conn = open_read_only(db_path)?;
    match latest_execution_metadata_value(&conn, document::STORED_KEY) {
        Some(json) => {
            serde_json::from_str(&json).map_err(|e| format!("the session's stored document: {e}"))
        }
        None => Ok(Document::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn params_are_name_value_words_and_nothing_else() {
        let args: Vec<String> = [
            "all",
            "workload=w.yaml",
            "table=mine",
            "--db=/tmp/x.db",
            "nq=10",
            "a b=c",
            "=x",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let got = cli_params(&args);
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got["table"], "mine");
        assert_eq!(got["nq"], "10");
    }
}
