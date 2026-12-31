// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A plot as it stands in an HTML document: the drawing, a target
//! over each point that tells its values, and the points as a table.

use super::{attribute_colour, escape};

/// A chart of more points than this takes no keyboard focus point by
/// point: its table is the faster way through them.
const FOCUSABLE_POINTS: usize = 60;
/// The radius of a point's target. A target is larger than the mark it
/// is over: 24 pixels across.
const TARGET_RADIUS: u32 = 12;

/// One drawn point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mark {
    /// The series it is of, as the legend names it.
    pub series: String,
    /// Where it stands on x, as the axis shows it.
    pub x: String,
    /// Its value, as a data label shows it.
    pub y: String,
    /// Where it is in the drawing, in the drawing's pixels.
    pub at: (i32, i32),
    /// The colour its series is drawn in.
    pub colour: (u8, u8, u8),
}

/// The body of a chart's section.
///
/// `svg` is the drawing, a whole `<svg>` element. `name` is what the
/// chart is called where it cannot be seen. `x_title` heads the x
/// column of the table.
///
/// Nothing is reachable by pointer alone: every value a target tells
/// is a row of the table under the chart.
pub(crate) fn chart(svg: &str, marks: &[Mark], name: &str, x_title: &str) -> String {
    let mut drawing = svg.trim().to_string();
    // The drawing is named, since an image with no name is skipped by
    // a reader that cannot see it.
    if let Some(rest) = drawing.strip_prefix("<svg ") {
        drawing = format!("<svg role=\"img\" aria-label=\"{}\" {rest}", escape(name));
    }
    if let Some(end) = drawing.rfind("</svg>") {
        drawing.insert_str(end, &targets(marks));
    }
    format!(
        "<div class=\"chart\">\n{drawing}\n{}</div>",
        table(marks, x_title)
    )
}

/// A target over each point.
fn targets(marks: &[Mark]) -> String {
    if marks.is_empty() {
        return String::new();
    }
    let focus = if marks.len() <= FOCUSABLE_POINTS {
        " tabindex=\"0\""
    } else {
        ""
    };
    let mut out = String::from("<g class=\"hits\">\n");
    for mark in marks {
        let (series, x, y) = (escape(&mark.series), escape(&mark.x), escape(&mark.y));
        out.push_str(&format!(
            "<circle cx=\"{}\" cy=\"{}\" r=\"{TARGET_RADIUS}\"{focus} data-s=\"{series}\" \
             data-x=\"{x}\" data-y=\"{y}\" aria-label=\"{series}, {x}: {y}\"/>\n",
            mark.at.0, mark.at.1
        ));
    }
    out.push_str("</g>\n");
    out
}

/// The points as a table, closed until the reader opens it.
fn table(marks: &[Mark], x_title: &str) -> String {
    if marks.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<details class=\"data\">\n<summary>The points of this chart</summary>\n\
         <div class=\"scroll\"><table>\n<thead><tr><th>Series</th>",
    );
    out.push_str(&format!(
        "<th class=\"n\">{}</th><th class=\"n\">Value</th></tr></thead>\n<tbody>\n",
        escape(x_title)
    ));
    for mark in marks {
        // The swatch is a drawing of its own, so that the rule that
        // gives a series its step for the reader's theme reaches it.
        out.push_str(&format!(
            "<tr><td><svg class=\"swatch\" width=\"12\" height=\"12\" aria-hidden=\"true\">\
             <rect width=\"12\" height=\"12\" rx=\"2\" fill=\"{}\"/></svg>{}</td>\
             <td class=\"n\">{}</td><td class=\"n\">{}</td></tr>\n",
            attribute_colour(mark.colour),
            escape(&mark.series),
            escape(&mark.x),
            escape(&mark.y)
        ));
    }
    out.push_str("</tbody>\n</table></div>\n</details>\n");
    out
}
