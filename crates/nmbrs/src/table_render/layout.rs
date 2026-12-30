// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A table's values laid out as headings and rows of text: down the
//! side by `group_by`, across by `pivot` (SRD-116 §10), or turned so
//! that each measure is a row (§11).

use super::grid::{ColumnCells, Grid, Tuple};

/// The heading of one column.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Heading {
    /// The words of the heading.
    pub title: String,
    /// The unit its values are in, shown once.
    pub unit: Option<String>,
    /// A short definition, shown under the heading.
    pub note: Option<String>,
}

impl Heading {
    fn plain(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    /// The heading on one line: `Serial p99 (ms)`.
    pub(crate) fn line(&self) -> String {
        match &self.unit {
            Some(unit) => format!("{} ({unit})", self.title),
            None => self.title.clone(),
        }
    }
}

/// A table as text, ready to be written in any form.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Drawn {
    /// One heading per column.
    pub header: Vec<Heading>,
    /// The rows, one cell per heading.
    pub rows: Vec<Vec<String>>,
    /// How many leading columns hold labels, not values. They are
    /// aligned as text.
    pub label_cols: usize,
    /// In a turned table, the definition of each row's measure, which
    /// is shown with the measure's name in the row's first cell.
    /// Empty otherwise.
    pub measure_notes: Vec<Option<String>>,
}

/// Lay a table out.
///
/// `grouped` is whether this destination takes thousands separators
/// where a column declares `scale: none`: a document does, and a CSV
/// file never does.
pub(crate) fn draw(grid: &Grid<'_>, grouped: bool) -> Drawn {
    if grid.spec.transpose {
        draw_turned(grid, grouped)
    } else {
        draw_across(grid, grouped)
    }
}

/// The usual form: a row per `group_by` tuple, a column per declared
/// column, and a spread column per pivot tuple.
fn draw_across(grid: &Grid<'_>, grouped: bool) -> Drawn {
    let spec = grid.spec;
    let mut header: Vec<Heading> = spec
        .group_by
        .iter()
        .map(|label| match spec.key(label) {
            Some(key) => Heading {
                title: key.title.clone().unwrap_or_else(|| label.clone()),
                unit: key.unit.clone(),
                note: key.note.clone(),
            },
            None => Heading::plain(label.clone()),
        })
        .collect();
    if grid.complete.is_some() {
        header.push(Heading::plain("state"));
    }
    // The state word is a label, so it aligns with the row keys and
    // not with the numbers.
    let label_cols = header.len();
    for column in &grid.columns {
        if column.pivots.is_empty() {
            header.push(column_heading(grid, column, None));
        } else {
            for pivot in &column.pivots {
                header.push(column_heading(grid, column, Some(pivot)));
            }
        }
    }

    let rows = grid
        .rows
        .iter()
        .map(|row| {
            let mut cells: Vec<String> = spec
                .group_by
                .iter()
                .zip(row)
                .map(|(label, value)| grid.shown_value(label, value).to_string())
                .collect();
            if let Some(complete) = &grid.complete {
                cells.push(
                    if complete.contains(row) {
                        "complete"
                    } else {
                        "active"
                    }
                    .to_string(),
                );
            }
            for column in &grid.columns {
                if column.pivots.is_empty() {
                    cells.push(column.shown.cell(column.value(row, None), grouped));
                } else {
                    for pivot in &column.pivots {
                        cells.push(column.shown.cell(column.value(row, Some(pivot)), grouped));
                    }
                }
            }
            cells
        })
        .collect();

    Drawn {
        header,
        rows,
        label_cols,
        measure_notes: Vec::new(),
    }
}

/// The turned form: a row per declared column, a column per
/// `group_by` tuple.
fn draw_turned(grid: &Grid<'_>, grouped: bool) -> Drawn {
    let spec = grid.spec;
    // A table with no `group_by` has one row, of no labels: the one
    // column of values.
    let across: &[Tuple] = &grid.rows;
    let mut header = vec![Heading::plain(
        spec.measure_title
            .clone()
            .unwrap_or_else(|| "Measure".to_string()),
    )];
    for tuple in across {
        header.push(Heading::plain(if spec.group_by.is_empty() {
            spec.value_title
                .clone()
                .unwrap_or_else(|| "Value".to_string())
        } else {
            shown_tuple(grid, &spec.group_by, tuple)
        }));
    }
    let rows = grid
        .columns
        .iter()
        .map(|column| {
            let mut cells = vec![column_heading(grid, column, None).line()];
            cells.extend(
                across
                    .iter()
                    .map(|tuple| column.shown.cell(column.value(tuple, None), grouped)),
            );
            cells
        })
        .collect();
    Drawn {
        header,
        rows,
        label_cols: 1,
        measure_notes: grid
            .columns
            .iter()
            .map(|c| c.spec.present.note.clone())
            .collect(),
    }
}

/// The heading of a declared column, or of one of the columns it is
/// spread into.
fn column_heading(grid: &Grid<'_>, column: &ColumnCells<'_>, pivot: Option<&Tuple>) -> Heading {
    let present = &column.spec.present;
    let from_name = present.title.is_none();
    let base = present.title.as_deref().unwrap_or(&column.spec.name);
    Heading {
        title: match pivot {
            Some(pivot) => spread_title(grid, base, pivot),
            None => base.to_string(),
        },
        unit: column
            .shown
            .heading_unit(base, from_name)
            .map(str::to_string),
        note: present.note.clone(),
    }
}

/// The title of a spread column: each `[<label>]` replaced by the
/// value the column is for, or the value in front when the title
/// has no placeholder (`live: recall@10`).
fn spread_title(grid: &Grid<'_>, title: &str, pivot: &Tuple) -> String {
    let mut out = title.to_string();
    let mut placed = false;
    for (label, value) in grid.spec.pivot.iter().zip(pivot) {
        let placeholder = format!("[{label}]");
        if out.contains(&placeholder) {
            out = out.replace(&placeholder, grid.shown_value(label, value));
            placed = true;
        }
    }
    if placed {
        out
    } else {
        format!("{}: {title}", shown_tuple(grid, &grid.spec.pivot, pivot))
    }
}

/// The values of a tuple as they are shown, several joined by `, `.
fn shown_tuple(grid: &Grid<'_>, labels: &[String], tuple: &Tuple) -> String {
    labels
        .iter()
        .zip(tuple)
        .map(|(label, value)| grid.shown_value(label, value))
        .collect::<Vec<_>>()
        .join(", ")
}
