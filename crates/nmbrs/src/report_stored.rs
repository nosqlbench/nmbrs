// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Tables stored in a session, as items of its report (SRD-64).
//!
//! `nmbrs report table --name <NAME> --create <spec>` stores a table in
//! a session. It is then a table item of that session's report, placed
//! after the items the report declares, for every form of the report
//! command: the listing, `report all`, a name, a glob, a figure number,
//! and the table renderer's own flags. Whichever form asks, the items
//! come from the one resolver (`report_cmd::resolve_items`), which
//! calls [`append`].
//!
//! A stored table is placed last so that the figure numbers of the
//! declared items do not move when one is stored.

use nmbrs_workload::report::{Kind, ReportItem};

use crate::report_cmd::{ParamOverlay, ResolvedReport};

/// Which of a resolved report's items are tables stored in the session.
#[derive(Debug, Clone, Default)]
pub(crate) struct StoredTables {
    /// The names of the report's items that are stored tables.
    pub items: Vec<String>,
    /// The names of stored tables that are not among the items: the
    /// report has an item of its own under each name, and that is the
    /// one read.
    pub shadowed: Vec<String>,
}

impl StoredTables {
    /// Whether the item `name` is a stored table.
    pub(crate) fn holds(&self, name: &str) -> bool {
        self.items.iter().any(|stored| stored == name)
    }

    /// What the command's opening line says of them after the count of
    /// items and where the report's own were read from: how many of
    /// the items are stored tables. Nothing where none is.
    pub(crate) fn described(&self) -> String {
        match self.items.len() {
            0 => String::new(),
            n => format!("; {n} of them table(s) stored in the session with --create"),
        }
    }

    /// Say, for each stored table the report's own item stands in
    /// front of, that it does. `command` is the command speaking.
    pub(crate) fn note_shadowed(&self, command: &str) {
        for name in &self.shadowed {
            eprintln!(
                "{command}: the report declares an item '{name}', and a table of that \
                 name was stored in the session with --create: the report's is the one read"
            );
        }
    }
}

/// Put the tables stored in the session `conn` reads after the
/// report's own items.
///
/// A stored table's `{name}` placeholders are filled with the params
/// the session recorded, as a stored item's are, and a param on this
/// command line wins. A stored table whose name the report already has
/// an item under is left out and recorded as shadowed: `--create`
/// refuses such a name, so the two share one only where the report in
/// hand is not the one the table was stored beside.
pub(crate) fn append(
    report: &mut ResolvedReport,
    conn: &rusqlite::Connection,
    overlay: &ParamOverlay,
) {
    let tables = nmbrs_metrics::reporters::sqlite::stored_tables(conn);
    if tables.is_empty() {
        return;
    }
    let mut params = crate::report_inputs::session_params(conn);
    params.extend(overlay.cli.iter().map(|(k, v)| (k.clone(), v.clone())));
    for (name, spec) in tables {
        if report.items.iter().any(|item| item.name == name) {
            report.stored.shadowed.push(name);
            continue;
        }
        let item = ReportItem {
            kind: Kind::Table,
            name: name.clone(),
            body: spec,
            ..Default::default()
        };
        report.items.push(crate::report_cmd::resolve_item(
            &item,
            &item.style,
            &params,
            overlay,
            &Default::default(),
        ));
        report.stored.items.push(name);
    }
}
