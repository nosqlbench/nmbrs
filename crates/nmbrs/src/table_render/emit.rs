// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A laid-out table written in each form it has: markdown for the
//! report file, plain text for the terminal, CSV for a file of data.

use super::layout::Drawn;

/// The table as GitHub-Flavored Markdown.
///
/// A heading is one line: its title, then its unit (SRD-116 §2). A
/// column's `note` is a second line of the heading, after `<br>`,
/// which GFM renders as a line break inside the cell. GFM allows a
/// table one header row, so a heading is never several rows.
///
/// Every cell is padded to its column's width, so the `|` grid lines
/// up when the file is read as text. Value columns are marked
/// right-aligned for the renderer.
pub(crate) fn markdown(drawn: &Drawn) -> String {
    let header: Vec<String> = drawn
        .header
        .iter()
        .map(|h| match &h.note {
            Some(note) => format!("{}<br>{}", escape(&h.line()), escape(note)),
            None => escape(&h.line()),
        })
        .collect();
    let rows: Vec<Vec<String>> = drawn
        .rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            row.iter()
                .enumerate()
                .map(|(c, cell)| match measure_note(drawn, r, c) {
                    Some(note) => format!("{}<br>{}", escape(cell), escape(note)),
                    None => escape(cell),
                })
                .collect()
        })
        .collect();

    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate().take(widths.len()) {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let mut out = String::new();
    let write_row = |out: &mut String, cells: &[String]| {
        out.push('|');
        for (i, cell) in cells.iter().enumerate().take(widths.len()) {
            if i < drawn.label_cols {
                out.push_str(&format!(" {:<w$} |", cell, w = widths[i]));
            } else {
                out.push_str(&format!(" {:>w$} |", cell, w = widths[i]));
            }
        }
        out.push('\n');
    };
    write_row(&mut out, &header);
    out.push('|');
    for (i, w) in widths.iter().enumerate() {
        if i < drawn.label_cols {
            out.push_str(&format!("-{}-|", "-".repeat(*w)));
        } else {
            out.push_str(&format!("-{}:|", "-".repeat(*w)));
        }
    }
    out.push('\n');
    for row in &rows {
        write_row(&mut out, row);
    }
    out
}

/// The table as plain text for a terminal.
///
/// A terminal table's width is the terminal's, so here a heading
/// wraps: one word per line, the definition under the title and the
/// unit last, directly above the values it labels.
pub(crate) fn console(drawn: &Drawn) -> String {
    let header: Vec<String> = drawn
        .header
        .iter()
        .map(|h| {
            let mut text = h.title.clone();
            if let Some(note) = &h.note {
                text.push(' ');
                text.push_str(note);
            }
            if let Some(unit) = &h.unit {
                text.push_str(&format!(" ({unit})"));
            }
            text
        })
        .collect();
    let rows: Vec<Vec<String>> = drawn
        .rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            row.iter()
                .enumerate()
                .map(|(c, cell)| match measure_note(drawn, r, c) {
                    Some(note) => format!("{cell}, {note}"),
                    None => cell.clone(),
                })
                .collect()
        })
        .collect();
    crate::report::markdown_table(&header, &rows, drawn.label_cols)
}

/// The table as CSV: a heading line, then the rows. Definitions are
/// not data and are left out; a cell holding a comma, a quote or a
/// line break is quoted.
pub(crate) fn csv(drawn: &Drawn) -> String {
    let mut out = String::new();
    let line = |cells: Vec<String>| {
        let quoted: Vec<String> = cells.iter().map(|c| csv_cell(c)).collect();
        format!("{}\n", quoted.join(","))
    };
    out.push_str(&line(drawn.header.iter().map(|h| h.line()).collect()));
    for row in &drawn.rows {
        out.push_str(&line(row.clone()));
    }
    out
}

/// The definition shown with a cell: in a turned table, that of the
/// measure a row is for, in the row's first cell.
fn measure_note(drawn: &Drawn, row: usize, col: usize) -> Option<&str> {
    if col != 0 {
        return None;
    }
    drawn.measure_notes.get(row)?.as_deref()
}

/// A cell's text inside a markdown table: a `|` would end the cell,
/// and a line break would end the row.
fn escape(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

fn csv_cell(text: &str) -> String {
    if text.contains([',', '"', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::Heading;
    use super::*;

    fn drawn() -> Drawn {
        Drawn {
            header: vec![
                Heading {
                    title: "Requests in flight".into(),
                    unit: Some("count".into()),
                    note: None,
                },
                Heading {
                    title: "live: p99 | client".into(),
                    unit: Some("ms".into()),
                    note: Some("99th percentile, one search".into()),
                },
            ],
            rows: vec![
                vec!["1".into(), "6.46".into()],
                vec!["16".into(), "1,204.50".into()],
            ],
            label_cols: 1,
            measure_notes: Vec::new(),
        }
    }

    /// The markdown form must stay a real GFM table: one header row,
    /// the delimiter immediately after, the same cell count on every
    /// line. Given several header lines a renderer stops recognising
    /// the table and reflows it into a paragraph.
    #[test]
    fn markdown_is_one_header_row_with_the_note_as_its_second_line() {
        let out = markdown(&drawn());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 4, "header + delimiter + rows:\n{out}");
        assert!(
            lines[0].contains("live: p99 \\| client (ms)<br>99th percentile, one search"),
            "{out}"
        );
        assert!(lines[0].contains("Requests in flight (count)"), "{out}");
        assert!(lines[1].chars().all(|c| "|-:".contains(c)), "{out}");
        assert!(
            lines[1].ends_with(":|"),
            "value columns right-align:\n{out}"
        );
        // An escaped pipe is text, not a cell boundary.
        let cells = |l: &str| l.replace("\\|", "").matches('|').count();
        assert!(lines.iter().all(|l| cells(l) == 3), "{out}");
        // The grid lines up when the file is read as text.
        let width = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == width), "{out}");
    }

    #[test]
    fn the_terminal_form_stacks_a_heading_over_its_unit() {
        let out = console(&drawn());
        let lines: Vec<&str> = out.lines().collect();
        let divider = lines.iter().position(|l| l.starts_with("|-")).unwrap();
        assert!(lines[divider - 1].contains("(count)"), "{out}");
        assert!(lines[divider - 1].contains("(ms)"), "{out}");
        assert!(
            lines[..divider].iter().any(|l| l.contains("percentile,")),
            "{out}"
        );
        assert!(!out.contains("<br>"), "{out}");
    }

    #[test]
    fn csv_quotes_what_would_break_a_line_and_leaves_definitions_out() {
        let out = csv(&drawn());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines[0],
            "Requests in flight (count),live: p99 | client (ms)"
        );
        assert_eq!(lines[2], "16,\"1,204.50\"");
    }

    #[test]
    fn a_turned_table_shows_a_measures_definition_with_its_name() {
        let turned = Drawn {
            header: vec![
                Heading {
                    title: "Measure".into(),
                    ..Default::default()
                },
                Heading {
                    title: "Live".into(),
                    ..Default::default()
                },
            ],
            rows: vec![vec!["Peak throughput (QPS)".into(), "7,141".into()]],
            label_cols: 1,
            measure_notes: vec![Some("at the best level".into())],
        };
        assert!(markdown(&turned).contains("Peak throughput (QPS)<br>at the best level"));
        assert!(console(&turned).contains("Peak throughput (QPS), at the best level"));
        assert!(csv(&turned).contains("Peak throughput (QPS),\"7,141\""));
    }
}
