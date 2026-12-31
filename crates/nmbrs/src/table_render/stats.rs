// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A row of stats (SRD-116 §4): the few numbers a reader wants first,
//! side by side.
//!
//! A row is laid out as the table its stats would be as columns, with
//! nothing to key a row by, so a stat's value is printed exactly as a
//! table beside it prints the same value. What a row adds is the rule
//! that a stat is one number.

use nmbrs_workload::report::table_spec::TableSpec;

use super::layout::Drawn;
use super::{emit, grid, html, layout};
use crate::report_source::ReportSource;

/// What a stat shows where its query yielded no series.
const ABSENT: &str = "n/a";

/// A row of stats rendered for each destination it has.
pub(crate) struct StatRow {
    /// Plain text for the terminal: a stat a line.
    pub console: String,
    /// A one-line GFM table: titles above values.
    pub markdown: String,
    /// A row of tiles, as HTML.
    pub tiles: String,
}

/// Render a row of stats: `spec`'s columns are its stats.
///
/// A stat whose query yields more than one series is an error that
/// names it and lists the label sets returned: nothing is picked for
/// the author. One whose query yields none reads `n/a` and is said, as
/// a value quoted in text is (§3): a section may be about a scenario
/// that did not run. `None` is a row none of whose stats has a value,
/// which is not drawn.
pub(crate) fn render(source: &ReportSource, spec: &TableSpec) -> Result<Option<StatRow>, String> {
    // For each stat, whether its query yielded no value.
    let mut absent: Vec<bool> = Vec::with_capacity(spec.columns.len());
    for stat in &spec.columns {
        let series = source
            .values(&stat.query)
            .map_err(|e| format!("stat '{}': {e}", stat.name))?;
        match series.as_slice() {
            [] => absent.push(true),
            [one] => absent.push(one.value.is_none()),
            many => {
                return Err(format!(
                    "stat '{}': `{}` yields {} series, and a stat is one number. Add the \
                     aggregation or the matchers that say which is meant. It returned: {}",
                    stat.name,
                    stat.query,
                    many.len(),
                    crate::computed::label_sets(many)
                ));
            }
        }
    }
    if absent.iter().all(|none| *none) {
        return Ok(None);
    }
    for (stat, _) in spec.columns.iter().zip(&absent).filter(|(_, none)| **none) {
        eprintln!(
            "nmbrs report: stat '{}': its query yielded no series; it reads `{ABSENT}`",
            stat.name
        );
    }
    let grid = grid::Grid::build(source, spec, &spec.columns[0].name)?;
    let mut drawn = layout::draw(&grid, true);
    // A row has no key, so a stat is a column and the one row holds
    // each stat's value where its column stands.
    for row in &mut drawn.rows {
        for (cell, _) in row.iter_mut().zip(&absent).filter(|(_, none)| **none) {
            *cell = ABSENT.to_string();
        }
    }
    Ok(Some(StatRow {
        console: lines(&drawn, &absent),
        markdown: emit::markdown(&drawn),
        tiles: html::tiles(&drawn, &absent),
    }))
}

/// A row of stats as text for a terminal: a line for each stat, with
/// its title, its value and unit, and its note.
///
/// A table's console form wraps each heading to the width of its
/// values. A row of stats is short numbers under titles of several
/// words, and that form would stand each title a word to a line.
///
/// `absent` says, for each stat, that it has no value: its unit is not
/// shown, as on a tile.
fn lines(drawn: &Drawn, absent: &[bool]) -> String {
    let values = drawn.rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let value = |i: usize| values.get(i).map(String::as_str).unwrap_or("");
    let width = |text: &str| text.chars().count();
    let title_width = drawn
        .header
        .iter()
        .map(|h| width(&h.title))
        .max()
        .unwrap_or(0);
    let value_width = (0..drawn.header.len())
        .map(|i| width(value(i)))
        .max()
        .unwrap_or(0);
    // Value and unit, so that notes begin in one column.
    let shown: Vec<String> = drawn
        .header
        .iter()
        .enumerate()
        .map(|(i, heading)| {
            let pad = " ".repeat(value_width - width(value(i)));
            let has_value = !absent.get(i).copied().unwrap_or(false);
            match (&heading.unit, has_value) {
                (Some(unit), true) => format!("{pad}{} {unit}", value(i)),
                _ => format!("{pad}{}", value(i)),
            }
        })
        .collect();
    let shown_width = shown.iter().map(|s| width(s)).max().unwrap_or(0);
    let mut out = String::new();
    for (heading, shown) in drawn.header.iter().zip(&shown) {
        let pad = " ".repeat(title_width - width(&heading.title));
        let mut line = format!("{}{pad}  {shown}", heading.title);
        if let Some(note) = &heading.note {
            line.push_str(&" ".repeat(shown_width - width(shown)));
            line.push_str(&format!("  ({note})"));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests;
