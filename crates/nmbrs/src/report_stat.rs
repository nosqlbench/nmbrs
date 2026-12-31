// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Rows of `stat` items in a rendered report (SRD-116 §4).
//!
//! A report declares its stats one at a time and a session stores
//! them one at a time. A reader sees rows: the stats that stand
//! together in a group, side by side. [`rows`] puts each row's stats
//! into one item, whose body is the table those stats are as columns,
//! and [`render`] draws that item: a one-line table in the markdown
//! page, a row of tiles in the HTML document, text on a console.
//!
//! A row is in the page and has no file of its own.

use std::path::Path;

use nmbrs_workload::report::heading::prettify_name;
use nmbrs_workload::report::table_spec::TableSpec;
use nmbrs_workload::report::{Destination, Kind, ReferenceSeries};

use crate::report_cmd::ResolvedItem;

/// Put the stats of each row into one item.
///
/// The item is named for the row, which is the name of the row's first
/// stat, and takes that stat's label, routing and split. Its body is
/// the row as a table reads it: a `column` block for each stat. A stat
/// that could not be resolved is the row's fault.
pub(crate) fn rows(items: Vec<ResolvedItem>) -> Vec<ResolvedItem> {
    let mut out: Vec<ResolvedItem> = Vec::with_capacity(items.len());
    for mut item in items {
        if item.kind != Kind::Stat {
            out.push(item);
            continue;
        }
        let column = format!("column {}:\n{}", item.name, item.body);
        let row = item.row.clone().unwrap_or_else(|| item.name.clone());
        match out
            .iter_mut()
            .find(|r| r.kind == Kind::Stat && r.name == row)
        {
            Some(first) => {
                first.body.push('\n');
                first.body.push_str(&column);
                if first.error.is_none() {
                    first.error = item.error;
                }
            }
            None => {
                item.name = row;
                item.body = column;
                out.push(item);
            }
        }
    }
    out
}

/// The stats of a row, by name, in the order they stand.
pub(crate) fn members(row: &ResolvedItem) -> Vec<String> {
    TableSpec::parse(&row.body)
        .map(|(spec, _)| spec.columns.into_iter().map(|c| c.name).collect())
        .unwrap_or_default()
}

/// Every stat of a report, by name: a workload's when `workload` is
/// given, else the ones the session stores. Any of them selects its row
/// (`nmbrs report stat <name>`), so these are what tab completion
/// offers there. Empty when the report cannot be read: completion is
/// best effort.
pub(crate) fn names(workload: Option<&Path>, session_db: Option<&Path>) -> Vec<String> {
    crate::report_cmd::resolve_items(
        workload,
        session_db,
        false,
        &crate::report_cmd::ParamOverlay::default(),
    )
    .map(|report| {
        report
            .items
            .iter()
            .filter(|item| item.kind == Kind::Stat)
            .flat_map(members)
            .collect()
    })
    .unwrap_or_default()
}

/// Draw one row of stats to each of `to`.
///
/// `row` is an item [`rows`] made, restricted to its tuple when it is
/// one rendering of a split. An error that begins with the no-data
/// mark is a row none of whose stats has a value yet.
pub(crate) fn render(
    row: &ResolvedItem,
    to: &[Destination],
    output_root: &Path,
    db: &Path,
    reference: &[ReferenceSeries],
) -> Result<(), String> {
    let named = |e: String| format!("stat row '{}': {e}", row.name);
    let no_data = || {
        format!(
            "{}stat row '{}' has no data: none of its stats yielded a value",
            crate::plot_metrics::PLOT_NO_DATA_PREFIX,
            row.name
        )
    };
    let (spec, _) = TableSpec::parse(&row.body).map_err(named)?;
    let Some(source) = crate::computed::open_source(db, reference).map_err(named)? else {
        return Err(no_data());
    };
    let Some(drawn) = crate::table_render::stats::render(&source.within(row.scope()), &spec)?
    else {
        return Err(no_data());
    };

    let label = row
        .label
        .clone()
        .unwrap_or_else(|| prettify_name(&row.name));
    let heading = crate::report::section_heading(row.headings, &label, "stat", None);
    let anchor = row.name_in_files();
    let page = output_root.join(
        row.target_file
            .as_deref()
            .unwrap_or(crate::report_frame::DEFAULT_FILE),
    );
    if to.contains(&Destination::SessionDir) {
        crate::report::write_named_section(
            &page,
            &anchor,
            &heading,
            &drawn.markdown,
            crate::report::WriteMode::Update,
        )
        .map_err(|e| named(format!("writing '{}': {e}", page.display())))?;
    }
    if to.contains(&Destination::Html) {
        crate::report_html::section(&page, &anchor, &heading, drawn.tiles);
    }
    if to.contains(&Destination::Stdout) {
        print!("{}", drawn.console);
    }
    if to.contains(&Destination::Stderr) {
        eprint!("{}", drawn.console);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
