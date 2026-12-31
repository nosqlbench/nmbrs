// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Renders a `table` item: MetricsQL columns over a session, shown
//! as the workload declared (SRD-46 v2, SRD-116 §2 and §9 to §11).
//!
//! The work is in three steps, one module each. [`grid`] evaluates
//! every column and files each value under its row and, where the
//! column is spread, its pivot value. [`layout`] turns the values
//! into headings and rows of text, in the usual form or turned.
//! [`emit`] writes that text as markdown, as plain text for the
//! terminal, or as CSV, and [`html`] as a table of an HTML document.
//! [`shown`] is how one column's values are printed, and is shared
//! with every other place a report prints a computed value. [`stats`]
//! is a row of `stat` items, which is laid out as a table is.

mod emit;
mod grid;
mod html;
mod layout;
pub(crate) mod order;
pub(crate) mod shown;
pub(crate) mod stats;
#[cfg(test)]
mod tests;
mod units;

use nmbrs_workload::report::table_spec::TableSpec;

use crate::report_source::ReportSource;

/// A table rendered for both destinations it has.
pub(crate) struct TableRendering {
    /// Plain-text form for the terminal: heading words stacked one
    /// per line.
    pub console: String,
    /// Valid GFM for the `.md` artifact: one header row.
    pub markdown: String,
    /// The table of an HTML document (SRD-116 §7).
    pub html: String,
}

impl TableRendering {
    /// The rendering of a table with no rows.
    pub(crate) fn empty() -> Self {
        Self {
            console: String::new(),
            markdown: String::new(),
            html: String::new(),
        }
    }

    /// Whether the table had no rows to show.
    pub(crate) fn is_empty(&self) -> bool {
        self.console.is_empty()
    }
}

/// Render one table.
///
/// `format` is `csv` for a CSV file; anything else is markdown.
/// `table_name` is for diagnostics: what a reader should be told
/// about the table is reported against the name they gave it.
///
/// A table none of whose columns yielded a series has no rows, and
/// renders as nothing; the caller says so.
pub(crate) fn render(
    source: &ReportSource,
    spec: &TableSpec,
    format: &str,
    table_name: &str,
) -> Result<TableRendering, String> {
    let grid = grid::Grid::build(source, spec, table_name)?;
    for warning in &grid.warnings {
        eprintln!("nmbrs report table: {warning}");
    }
    if grid.rows.is_empty() {
        return Ok(TableRendering::empty());
    }
    if format.eq_ignore_ascii_case("csv") {
        // CSV is not markdown: the same text serves both destinations.
        let text = emit::csv(&layout::draw(&grid, false));
        return Ok(TableRendering {
            console: text.clone(),
            markdown: text,
            // A document shows the table, whatever its file holds.
            html: html::table(&layout::draw(&grid, true)),
        });
    }
    let drawn = layout::draw(&grid, true);
    Ok(TableRendering {
        console: emit::console(&drawn),
        markdown: emit::markdown(&drawn),
        html: html::table(&drawn),
    })
}
