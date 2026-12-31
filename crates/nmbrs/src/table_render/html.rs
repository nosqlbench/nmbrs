// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A laid-out table as it stands in an HTML document (SRD-116 §7),
//! and a row of stats as tiles (§4).

use super::layout::{Drawn, Heading};
use crate::report_html::escape;

/// The table as HTML: value columns right-aligned in tabular figures,
/// each heading with its unit beside it and its definition under it.
pub(crate) fn table(drawn: &Drawn) -> String {
    let class = |column: usize| {
        if column < drawn.label_cols {
            ""
        } else {
            " class=\"n\""
        }
    };
    let mut out = String::from("<div class=\"scroll\"><table>\n<thead><tr>");
    for (c, heading) in drawn.header.iter().enumerate() {
        out.push_str(&format!("<th{}>{}</th>", class(c), heading_html(heading)));
    }
    out.push_str("</tr></thead>\n<tbody>\n");
    for (r, row) in drawn.rows.iter().enumerate() {
        out.push_str("<tr>");
        for (c, cell) in row.iter().enumerate() {
            // A turned table's first cell names a measure, and carries
            // the measure's definition.
            let note = (c == 0)
                .then(|| drawn.measure_notes.get(r).and_then(|n| n.as_deref()))
                .flatten()
                .map(|n| format!("<span class=\"note\">{}</span>", escape(n)))
                .unwrap_or_default();
            out.push_str(&format!("<td{}>{}{note}</td>", class(c), escape(cell)));
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody>\n</table></div>");
    out
}

fn heading_html(heading: &Heading) -> String {
    let mut out = escape(&heading.title);
    if let Some(unit) = &heading.unit {
        out.push_str(&format!(" <span class=\"unit\">({})</span>", escape(unit)));
    }
    if let Some(note) = &heading.note {
        out.push_str(&format!("<span class=\"note\">{}</span>", escape(note)));
    }
    out
}

/// A row of stats as tiles: for each, its title, its value with the
/// unit beside it, and its definition.
///
/// `drawn` is the row as a table lays it out: a heading for each stat
/// and one row of values. `absent` says, for each stat, that it has no
/// value: its tile shows what the row holds in its place, and no unit.
pub(crate) fn tiles(drawn: &Drawn, absent: &[bool]) -> String {
    let values = drawn.rows.first().map(Vec::as_slice).unwrap_or(&[]);
    let mut out = String::from("<div class=\"tiles\">\n");
    for (i, heading) in drawn.header.iter().enumerate() {
        let value = values.get(i).map(String::as_str).unwrap_or("");
        let has_value = !absent.get(i).copied().unwrap_or(false);
        out.push_str("<div class=\"tile\">");
        out.push_str(&format!(
            "<div class=\"label\">{}</div>",
            escape(&heading.title)
        ));
        out.push_str(&format!("<div class=\"value\">{}", escape(value)));
        if let (Some(unit), true) = (&heading.unit, has_value) {
            out.push_str(&format!("<span class=\"unit\">{}</span>", escape(unit)));
        }
        out.push_str("</div>");
        if let Some(note) = &heading.note {
            out.push_str(&format!("<div class=\"note\">{}</div>", escape(note)));
        }
        out.push_str("</div>\n");
    }
    out.push_str("</div>");
    out
}
