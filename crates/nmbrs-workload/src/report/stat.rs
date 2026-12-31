// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `stat` item (SRD-116 §4): one number a reader wants first.
//!
//! A stat is a column with no table around it: a query that yields
//! one value, and how the value is shown. It takes exactly the fields
//! a `column` block takes. Consecutive stats of a group are one row,
//! which is one section of the page: a one-line table in markdown, a
//! row of tiles in HTML.
//!
//! ```yaml
//!   headline: |
//!     stat peak_qps:
//!       query: max(cycles_total_rate{phase="sweep_probe"})
//!       title: Peak QPS
//!       precision: 0
//!     stat serial_p99:
//!       query: avg(cycles_servicetime_p99{phase="serial_probe"})
//!       title: Serial p99
//!       unit: ms
//! ```
//!
//! Every stat of a row records the row it is in ([`ReportItem::row`],
//! the name of the row's first stat), so a row is the same row when
//! its stats are read back one at a time from a session.

use super::heading::prettify_name;
use super::present::{PRESENTATION_FIELDS, Presentation};
use super::table_spec::{ColumnSpec, TableSpec, field_line};
use super::{Destination, Kind, ReportItem};

/// The column a stat is: its query and how its value is shown.
///
/// `body` is the stat's lines less the ones that are about the item
/// and not the value (`label`, `to`, `split_by`).
pub fn column(name: &str, body: &str) -> Result<ColumnSpec, String> {
    let fields = || format!("query, {}", PRESENTATION_FIELDS.join(", "));
    let mut query: Option<String> = None;
    let mut present = Presentation::default();
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Some((field, value)) = field_line(line) else {
            return Err(format!(
                "`{line}` is not a field. A stat holds {}",
                fields()
            ));
        };
        if field == "query" {
            if query.is_some() {
                return Err("has two `query:` lines, and a stat is one number".to_string());
            }
            if value.is_empty() {
                return Err("`query:` has no expression".to_string());
            }
            query = Some(value.to_string());
            continue;
        }
        if !present.set(field, value)? {
            return Err(format!(
                "`{field}` is not a field. A stat holds {}",
                fields()
            ));
        }
    }
    let query = query
        .ok_or_else(|| "has no `query:`. A stat is the one value its query yields".to_string())?;
    Ok(ColumnSpec {
        name: name.to_string(),
        query,
        present,
    })
}

/// The table a row of stats is drawn as: its stats as columns, side by
/// side, with nothing to key a row by.
pub fn row_table(columns: Vec<ColumnSpec>) -> TableSpec {
    TableSpec {
        columns,
        ..TableSpec::default()
    }
}

/// Read a stat's lines into `item`: the lines about the item (`label`,
/// `to`, `split_by`, and the `target`, `order` and `row` of the stored
/// form) are taken, and the rest are its column, checked here so that
/// a stat with no query is refused when the workload loads.
pub(super) fn finalize(item: &mut ReportItem, lines: &[String]) -> Result<(), String> {
    let mut body: Vec<&str> = Vec::new();
    for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        if let Some(rest) = super::strip_directive_keyword(line, "label") {
            item.label = Some(super::parse_quoted_or_bare(rest));
        } else if let Some(rest) = super::strip_directive_keyword(line, "to") {
            item.style.destinations = Some(Destination::parse_list(rest)?);
        } else if let Some(rest) = super::strip_directive_keyword(line, "target") {
            item.target_file = Some(rest.trim().to_string());
        } else if let Some(n) = super::strip_directive_keyword(line, "order")
            .and_then(|r| r.trim().parse::<usize>().ok())
        {
            item.order = Some(n);
        } else if let Some(rest) = super::strip_directive_keyword(line, "row") {
            item.row = Some(rest.trim().to_string());
        } else if item.style.views.take_item_line(Kind::Stat, line)?.is_none() {
            body.push(line);
        }
    }
    item.body = body.join("\n");
    column(&item.name, &item.body).map(|_| ())
}

/// Put a stat that follows `before` in its group into a row.
///
/// The first stat of a run of them begins a row and heads it: with its
/// `label`, or else the name of its group as a heading. A stat that
/// follows another joins that row, and is routed and split as the row
/// is, so it may not say otherwise, nor carry a label that would head
/// nothing.
pub(super) fn join_row(
    item: &mut ReportItem,
    before: Option<&ReportItem>,
    group: &str,
) -> Result<(), String> {
    let Some(prev) = before.filter(|b| b.kind == Kind::Stat) else {
        item.row = Some(item.name.clone());
        if item.label.is_none() {
            item.label = Some(prettify_name(group));
        }
        return Ok(());
    };
    let row = prev.row.clone().unwrap_or_else(|| prev.name.clone());
    if item.label.is_some() {
        return Err(format!(
            "`label` heads a row of stats, and this one is in the row that '{row}' begins. \
             Write the label on '{row}', or put an item between the two to begin a second row"
        ));
    }
    if item.style.destinations.is_some() && item.style.destinations != prev.style.destinations {
        return Err(format!(
            "`to` routes a row of stats, and this one is in the row that '{row}' begins. \
             Write `to` on '{row}'"
        ));
    }
    if !item.style.views.split_by.is_empty()
        && item.style.views.split_by != prev.style.views.split_by
    {
        return Err(format!(
            "`split_by:` splits a row of stats, and this one is in the row that '{row}' begins. \
             Write `split_by:` on '{row}'"
        ));
    }
    item.row = Some(row);
    item.style.destinations = prev.style.destinations.clone();
    item.style.views.split_by = prev.style.views.split_by.clone();
    Ok(())
}

#[cfg(test)]
mod tests;
