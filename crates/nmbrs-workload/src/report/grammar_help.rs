// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a report holds beyond the per-item directives of
//! [`super::vocab`], each form with one line that says what it does
//! (SRD-116 §8).
//!
//! `nmbrs report <kind> --help` prints these. The tests here hold
//! them to the parsers: a directive a parser reads has a line here,
//! so help does not fall behind the grammar.

/// One form of the grammar and what it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Form {
    /// The form as it is written.
    pub form: &'static str,
    /// What it does, in one line.
    pub help: &'static str,
}

const fn form(form: &'static str, help: &'static str) -> Form {
    Form { form, help }
}

/// The lines of a table's body.
pub const TABLE_BODY: &[Form] = &[
    form(
        "column <name>:",
        "a column; its fields are indented under it",
    ),
    form(
        "query: <name>: <metricsql>",
        "a column on one line, headed by its name",
    ),
    form(
        "group_by: <label>[, <label>]",
        "a row for each distinct value",
    ),
    form(
        "pivot: <label>[, <label>]",
        "columns across each distinct value, for every column whose series carry the label",
    ),
    form(
        "transpose: true",
        "measures down the side, and a column for each row",
    ),
    form(
        "measure_title: <text>",
        "heading of the first column of a turned table",
    ),
    form(
        "value_title: <text>",
        "heading of the value column of a turned table with no group_by",
    ),
    form(
        "key <label>:",
        "how a group_by or pivot label is shown; its fields are indented under it",
    ),
    form(
        "state: <metricsql>",
        "a row is complete once this yields a value for it",
    ),
    form(
        "executions: latest-per-instance | latest | all | <id>",
        "which executions of a refined session are read",
    ),
];

/// The fields of a `column` block.
pub const COLUMN_FIELDS: &[Form] = &[
    form(
        "query: <metricsql>",
        "what the column shows (a block's own)",
    ),
    form(
        "query: >-",
        "the same, written on the lines indented under it",
    ),
    form(
        "title: <text>",
        "the heading; `[label]` stands for a pivot value",
    ),
    form(
        "unit: <text>",
        "shown in the heading; ns, us, ms or s also converts a time",
    ),
    form(
        "stored: ns | us | ms | s",
        "the unit the series is recorded in, when its name does not say",
    ),
    form("precision: <n>", "decimal places"),
    form(
        "scale: auto | none | K | M | G | Ki | Mi | Gi",
        "one multiplier for the whole column; none prints every digit",
    ),
    form("note: <text>", "a line under the heading"),
];

/// The fields of a `key` block.
pub const KEY_FIELDS: &[Form] = &[
    form("title: <text>", "the heading of the label's column"),
    form("unit: <text>", "shown in the heading"),
    form("note: <text>", "a line under the heading"),
    form(
        "value <as recorded>: <as shown>",
        "a value's name; values are ordered as listed, the rest after them",
    ),
];

/// The lines that put a table or a plot under a view (SRD-113): the
/// labels of a scenario node that declares `anchor: <view>`. They are
/// the report's to read, ahead of the item's body, and a test holds
/// them to [`super::views::KEYS`].
/// The fields of a `stat`: those of a `column` block, said of one
/// value (SRD-116 §4). A test holds the two lists to the same fields.
pub const STAT_FIELDS: &[Form] = &[
    form("query: <metricsql>", "the one value the stat shows"),
    form(
        "query: >-",
        "the same, written on the lines indented under it",
    ),
    form("title: <text>", "what the value is, above it"),
    form(
        "unit: <text>",
        "shown beside the value; ns, us, ms or s also converts a time",
    ),
    form(
        "stored: ns | us | ms | s",
        "the unit the series is recorded in, when its name does not say",
    ),
    form("precision: <n>", "decimal places"),
    form(
        "scale: auto | none | K | M | G | Ki | Mi | Gi",
        "a multiplier; none prints every digit",
    ),
    form("note: <text>", "a line under the value"),
];

/// The lines of a `stat` that are about its row and not its value
/// (SRD-116 §4).
pub const STAT_ROW: &[Form] = &[
    form(
        "label \"<words>\"",
        "the heading of the row this stat begins; without it, the name of its group",
    ),
    form(
        "to sessiondir | stdout | stderr | html | none",
        "where the row goes, one or several; written on the stat that begins it",
    ),
    form(
        "split_by: @<view>, <label>",
        "the row once for each tuple of the labels; written on the stat that begins it",
    ),
];

pub const UNDER_A_VIEW: &[Form] = &[
    form(
        "group_by: @<view>",
        "a table: the view's labels are its first keys, in every query; its own may follow (`@<view>, conc`)",
    ),
    form(
        "series: @<view>",
        "a plot: the view's labels key its series, ahead of the ones it names",
    ),
    form(
        "split_by: @<view>, <label>",
        "one rendering for each tuple of the labels, each with its own section and files",
    ),
];

/// The lines of a plot's body. A per-axis line is shown for axis 1;
/// `y2-` to `y4-` take the same.
///
/// The plot's parser is the renderer's, in the `nmbrs` crate, and a
/// test beside it parses a body for every form here.
pub const PLOT_BODY: &[Form] = &[
    form(
        "y1: <metricsql>",
        "a query on axis 1 (`y2:` to `y4:` are further axes); written again, one more query on that axis",
    ),
    form(
        "x: <label>",
        "x positions from a label of the y series; values that are names make a categorical axis",
    ),
    form(
        "x1: <metricsql>",
        "x positions from a query, paired with every y query by their labels",
    ),
    form(
        "series: <label>, …",
        "the labels that tell one series from another; `*` is every label that varies",
    ),
    form(
        "reduce: avg | last | none",
        "how the samples of a pair become points",
    ),
    form(
        "kind: line | bar",
        "lines, or a bar for each series at each category",
    ),
    form(
        "x-order: [<value>, …]",
        "these categories first, in this order; the rest follow in natural order",
    ),
    form(
        "title: <text>",
        "the caption, where the item has no `label`",
    ),
    form("legend: <position> | none", "where the legend goes"),
    form("x-legend: <text>", "the x axis's title"),
    form("x-unit: <unit>", "the x axis's unit, as `y1-unit:`"),
    form(
        "x-stored: ns | us | ms | s",
        "the unit the x values are in, as `y1-stored:`",
    ),
    form(
        "x-scale: auto | linear | log | dec | bin",
        "the x axis's scale",
    ),
    form(
        "x-range: [<low>, <high>]",
        "the x axis's bounds; `x-min:` and `x-max:` give one",
    ),
    form("x-ticks: <n>, … | auto | <metricsql>", "the x axis's ticks"),
    form("y1-label: <text>", "the axis's title"),
    form(
        "y1-legend: <template>",
        "its series' names in the legend; `[label]` is a label's value",
    ),
    form(
        "y1-unit: <unit>",
        "a time unit (ns, us, ms, s) converts the axis; anything else is a label; shown once, in the title",
    ),
    form(
        "y1-stored: ns | us | ms | s",
        "the unit its queries yield, where their names do not say",
    ),
    form(
        "y1-scale: auto | linear | log | dec | bin",
        "the axis's scale",
    ),
    form(
        "y1-range: [<low>, <high>]",
        "the axis's bounds; `y1-min:` and `y1-max:` give one",
    ),
    form("y1-ticks: <n>, … | auto | <metricsql>", "the axis's ticks"),
    form(
        "y2-side: left | right",
        "which side an axis after the first is read on",
    ),
    form(
        "y-side: left | right",
        "the side of every axis after the first",
    ),
    form("y-labels: [<text>, …]", "the axes' titles, axis by axis"),
    form(
        "y-legends: [<template>, …]",
        "the queries' legend names: axis by axis, then in the order an axis's queries are written",
    ),
    form("y-units: [<unit>, …]", "the axes' units, axis by axis"),
    form(
        "y-ranges: [[<low>, <high>], …]",
        "the axes' bounds; `[,]` leaves one to the data",
    ),
    form(
        "color: <label> | none",
        "one color for each value of a label",
    ),
    form(
        "shape: <label> | none",
        "one marker shape for each value of a label",
    ),
    form(
        "y-datapoints: inline | extremes | callouts | none",
        "each point's value written beside it",
    ),
    form(
        "point-label1: * | <label>, … | x | y | n",
        "text beside each point: labels, or its position or sample count",
    ),
];

/// The keys of the report's `document:` mapping.
pub const DOCUMENT_KEYS: &[Form] = &[
    form("title: <text>", "the document's title"),
    form("subtitle: <text>", "a line under the title"),
    form(
        "frame: session | minimal | none",
        "Run Details first, last, or not at all",
    ),
    form(
        "headings: numbered | plain",
        "`3. Label (plot)`, or the label alone",
    ),
];

/// What a report's words may hold: a label, a text body, the
/// document's title.
pub const IN_TEXT: &[Form] = &[
    form("{param}", "the value the session ran with"),
    form(
        "[[ <metricsql> | unit= stored= precision= scale= ]]",
        "one value computed from the session, shown as a column of it would be",
    ),
];

/// The report's `reference:` block.
pub const REFERENCE: &[Form] = &[form(
    "<name>{<label>=\"<value>\", …} <number>",
    "a series the run did not record, read by any expression of the report",
)];

#[cfg(test)]
mod tests {
    use super::*;

    /// The first word of a form: the directive it documents.
    fn word(form: &Form) -> &str {
        form.form
            .split([':', ' '])
            .next()
            .expect("a form opens with its word")
    }

    fn words(forms: &[Form]) -> Vec<&str> {
        forms.iter().map(word).collect()
    }

    #[test]
    fn every_line_a_table_body_reads_has_its_help() {
        let documented = words(TABLE_BODY);
        for directive in super::super::table_spec::LINE_DIRECTIVES {
            let word = directive.trim_end_matches(':');
            assert!(documented.contains(&word), "no help for `{directive}`");
        }
        for block in ["column", "key", "query"] {
            assert!(documented.contains(&block), "no help for `{block}`");
        }
    }

    #[test]
    fn every_presentation_field_has_its_help() {
        let documented = words(COLUMN_FIELDS);
        for field in super::super::present::PRESENTATION_FIELDS {
            assert!(documented.contains(field), "no help for `{field}`");
        }
        // The closed sets are the ones the parser accepts.
        let scale = COLUMN_FIELDS.iter().find(|f| word(f) == "scale").unwrap();
        for accepted in super::super::present::SCALE_WORDS {
            assert!(
                scale.form.contains(accepted),
                "scale help lacks `{accepted}`"
            );
        }
        let stored = COLUMN_FIELDS.iter().find(|f| word(f) == "stored").unwrap();
        for accepted in super::super::present::STORED_WORDS {
            assert!(
                stored.form.contains(accepted),
                "stored help lacks `{accepted}`"
            );
        }
    }

    #[test]
    fn a_stats_help_names_the_values_its_lines_take() {
        // Its fields are a column's, with a column's closed sets.
        for (field, accepted) in [
            ("scale", super::super::present::SCALE_WORDS),
            ("stored", super::super::present::STORED_WORDS),
        ] {
            let help = STAT_FIELDS.iter().find(|f| word(f) == field).unwrap();
            for value in accepted {
                assert!(help.form.contains(value), "{field} help lacks `{value}`");
            }
        }
        // Its row goes to any destination a report item does.
        let to = STAT_ROW.iter().find(|f| word(f) == "to").unwrap();
        for name in super::super::vocab::DESTINATION_NAMES {
            assert!(to.form.contains(name), "`to` help lacks `{name}`");
        }
        // And a line of its row is one a stat reads.
        for line in ["label \"At a glance\"", "to html", "split_by: @sweep"] {
            let group = format!("stat s:\n  {line}\n  query: max(x)\n");
            let parsed = super::super::parse_report(&serde_json::json!({ "g": group }));
            assert!(
                parsed.is_ok(),
                "`{line}` is documented and not read: {parsed:?}"
            );
        }
        assert_eq!(words(STAT_ROW), ["label", "to", "split_by"]);
    }

    #[test]
    fn every_line_that_takes_a_view_has_its_help() {
        assert_eq!(words(UNDER_A_VIEW), crate::report::views::KEYS);
    }

    #[test]
    fn every_document_key_has_its_help() {
        // A key the parser reads is accepted here; one it does not is
        // refused with the list of those it does.
        for key in words(DOCUMENT_KEYS) {
            let value = match key {
                "frame" => "minimal",
                "headings" => "plain",
                _ => "words",
            };
            let parsed = super::super::Document::parse(&serde_json::json!({ key: value }));
            assert!(
                parsed.is_ok(),
                "`{key}` is documented and not read: {parsed:?}"
            );
        }
        let refused = super::super::Document::parse(&serde_json::json!({ "colour": "red" }))
            .expect_err("an unknown key is refused");
        for key in words(DOCUMENT_KEYS) {
            assert!(
                refused.contains(key),
                "`{key}` is read and not in: {refused}"
            );
        }
    }
}
