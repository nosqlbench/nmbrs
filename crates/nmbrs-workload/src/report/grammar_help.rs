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
