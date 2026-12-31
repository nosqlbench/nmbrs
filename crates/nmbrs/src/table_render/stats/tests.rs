// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A row of stats as text for a terminal.

use super::lines;
use crate::table_render::layout::{Drawn, Heading};

fn heading(title: &str, unit: Option<&str>, note: Option<&str>) -> Heading {
    Heading {
        title: title.to_string(),
        unit: unit.map(str::to_string),
        note: note.map(str::to_string),
    }
}

#[test]
fn a_row_on_a_terminal_is_a_line_for_each_stat() {
    let drawn = Drawn {
        header: vec![
            heading(
                "Deepest probe",
                Some("cycles"),
                Some("the most one probe ran"),
            ),
            heading("Depths probed", None, None),
            heading("Never recorded", Some("ms"), Some("not in this run")),
        ],
        rows: vec![vec!["1,000".into(), "3".into(), "n/a".into()]],
        label_cols: 0,
        measure_notes: Vec::new(),
    };
    // Titles in one column, values aligned to the right, a unit beside
    // its value and not beside a value that is absent, notes in one
    // column, and no line ending in spaces.
    assert_eq!(
        lines(&drawn, &[false, false, true]),
        "Deepest probe   1,000 cycles  (the most one probe ran)\n\
         Depths probed       3\n\
         Never recorded    n/a         (not in this run)\n"
    );
}

#[test]
fn a_row_of_one_stat_is_one_line() {
    let drawn = Drawn {
        header: vec![heading("Peak", Some("ops/s"), None)],
        rows: vec![vec!["412".into()]],
        label_cols: 0,
        measure_notes: Vec::new(),
    };
    assert_eq!(lines(&drawn, &[false]), "Peak  412 ops/s\n");
}
