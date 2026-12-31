// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a `table` item declares: its columns, the labels that name
//! its rows, and how it is laid out (SRD-116 §2, §9, §10, §11).
//!
//! A table body is lines. Most are one directive each (`group_by:`,
//! `query:`); a `column <name>:` or `key <label>:` line opens a block
//! whose fields follow on their own lines until the next directive.
//! Indentation carries no meaning here, so a body survives the trip
//! through the session db, which re-indents it.
//!
//! [`TableSpec::parse`] reads the directives it owns and hands back
//! the lines it does not, which are the older `;`-separated summary
//! forms that [`crate::model::SummaryConfig`] still reads.

use super::present::{PRESENTATION_FIELDS, Presentation, unquote};

/// One declared column: a MetricsQL expression and how its values
/// are shown.
#[derive(Debug, Clone, PartialEq)]
pub struct ColumnSpec {
    /// The column's name, as written.
    pub name: String,
    /// The MetricsQL expression.
    pub query: String,
    /// How the values are shown.
    pub present: Presentation,
}

/// How one label of `group_by` or `pivot` is shown.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeySpec {
    /// The label this block is about.
    pub label: String,
    /// The heading of the label's column.
    pub title: Option<String>,
    /// A unit for the heading, shown once.
    pub unit: Option<String>,
    /// A short definition, shown under the heading.
    pub note: Option<String>,
    /// `(as recorded, as shown)` for each named value, in the order
    /// the values are to appear.
    pub values: Vec<(String, String)>,
}

impl KeySpec {
    /// The text shown for one recorded value of the label.
    pub fn shown<'a>(&'a self, recorded: &'a str) -> &'a str {
        self.values
            .iter()
            .find(|(raw, _)| raw == recorded)
            .map(|(_, shown)| shown.as_str())
            .unwrap_or(recorded)
    }

    /// Where a recorded value stands among the named ones. A value
    /// that was not named comes after every one that was.
    pub fn rank(&self, recorded: &str) -> usize {
        self.values
            .iter()
            .position(|(raw, _)| raw == recorded)
            .unwrap_or(usize::MAX)
    }
}

/// A table's declaration.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableSpec {
    /// Columns, in declaration order.
    pub columns: Vec<ColumnSpec>,
    /// Labels whose value tuples are the rows.
    pub group_by: Vec<String>,
    /// Labels whose value tuples are laid across the table (§10).
    pub pivot: Vec<String>,
    /// Presentation of the labels above (§9).
    pub keys: Vec<KeySpec>,
    /// Draw each column as a row and each row as a column (§11).
    pub transpose: bool,
    /// Heading of the first column of a turned table.
    pub measure_title: Option<String>,
    /// Heading of the value column of a turned table with no
    /// `group_by`.
    pub value_title: Option<String>,
    /// `state: <expr>`: a row is `complete` when the expression
    /// yields a value for it and `active` otherwise.
    pub state_query: Option<String>,
}

/// The directives that are a line of their own. A line that opens
/// with one of these ends an open `column` or `key` block.
pub(crate) const LINE_DIRECTIVES: &[&str] = &[
    "group_by:",
    "pivot:",
    "transpose:",
    "measure_title:",
    "value_title:",
    "state:",
    "executions:",
];

/// A block whose fields are still being read.
enum Open {
    Column {
        name: String,
        query: Option<String>,
        present: Presentation,
    },
    Key(KeySpec),
}

impl TableSpec {
    /// The presentation declared for a label, if any.
    pub fn key(&self, label: &str) -> Option<&KeySpec> {
        self.keys.iter().find(|k| k.label == label)
    }

    /// Read the table directives out of a body.
    ///
    /// Returns the spec and the lines it does not own, in order. An
    /// error names what was written and what would be accepted; a
    /// directive is never read as something else or dropped.
    pub fn parse(body: &str) -> Result<(Self, Vec<String>), String> {
        let (spec, residual) = Self::parse_deferring_keys(body)?;
        spec.check_keys()?;
        Ok((spec, residual))
    }

    /// [`Self::parse`] without the rule that a `key` block names a
    /// label of `group_by` or `pivot`.
    ///
    /// A table that takes a view (SRD-113) is keyed by the view's
    /// labels ahead of its own, and they are not in its body until
    /// the views are known. Its body is read with this when the
    /// report is parsed, and with [`Self::parse`] once
    /// [`under_view`] has written the labels in.
    pub fn parse_deferring_keys(body: &str) -> Result<(Self, Vec<String>), String> {
        let cleaned = crate::model::strip_hash_line_comments(body);
        let mut spec = TableSpec::default();
        let mut residual: Vec<String> = Vec::new();
        let mut open: Option<Open> = None;

        for line in cleaned.lines().map(str::trim).filter(|l| !l.is_empty()) {
            // A new block.
            if let Some(name) = block_header(line, "column") {
                close(&mut open, &mut spec)?;
                if name.is_empty() {
                    return Err(
                        "`column` is followed by the column's name: `column <name>:`".into(),
                    );
                }
                open = Some(Open::Column {
                    name: name.to_string(),
                    query: None,
                    present: Presentation::default(),
                });
                continue;
            }
            if let Some(label) = block_header(line, "key") {
                close(&mut open, &mut spec)?;
                if label.is_empty() {
                    return Err("`key` is followed by a label: `key <label>:`".into());
                }
                open = Some(Open::Key(KeySpec {
                    label: label.to_string(),
                    ..Default::default()
                }));
                continue;
            }

            // The removed spelling, refused by name so that a table
            // written for it does not render without its notes.
            if line.starts_with("header ") && line.contains(':') {
                return Err(format!(
                    "`{line}`: `header <col>:` was removed. Declare the column as a \
                     `column <name>:` block and give it a `note:` (a definition under \
                     the heading) or a `title:` (the heading itself)"
                ));
            }

            // A `query:` line. Inside a column block that has no
            // query yet it is that column's expression, taken whole.
            // Anywhere else it is a column of its own.
            if let Some(payload) = query_payload(line) {
                if let Some(Open::Column { query, .. }) = open.as_mut()
                    && query.is_none()
                    && line.starts_with("query:")
                {
                    if payload.is_empty() {
                        return Err("`query:` has no expression".into());
                    }
                    *query = Some(payload.to_string());
                    continue;
                }
                close(&mut open, &mut spec)?;
                let (name, expr) = short_form_column(line, payload)?;
                spec.columns.push(ColumnSpec {
                    name,
                    query: expr,
                    present: Presentation::default(),
                });
                continue;
            }

            // A directive that is a line of its own.
            if LINE_DIRECTIVES.iter().any(|d| line.starts_with(d)) {
                close(&mut open, &mut spec)?;
                if let Some(rest) = line.strip_prefix("group_by:") {
                    spec.group_by = label_list(rest);
                } else if let Some(rest) = line.strip_prefix("pivot:") {
                    spec.pivot = label_list(rest);
                } else if let Some(rest) = line.strip_prefix("transpose:") {
                    spec.transpose = match rest.trim() {
                        "true" => true,
                        "false" => false,
                        other => {
                            return Err(format!("`transpose: {other}` is not `true` or `false`"));
                        }
                    };
                } else if let Some(rest) = line.strip_prefix("measure_title:") {
                    spec.measure_title = Some(unquote(rest).to_string());
                } else if let Some(rest) = line.strip_prefix("value_title:") {
                    spec.value_title = Some(unquote(rest).to_string());
                } else if let Some(rest) = line.strip_prefix("state:") {
                    let expr = rest.trim();
                    if !expr.is_empty() {
                        spec.state_query = Some(expr.to_string());
                    }
                } else {
                    // `executions:` is read by the renderer from the
                    // body as written; it is listed here so that it
                    // ends a block.
                    residual.push(line.to_string());
                }
                continue;
            }

            // A field of the open block.
            match open.as_mut() {
                Some(Open::Column { name, present, .. }) => {
                    let (field, value) = field_line(line).ok_or_else(|| {
                        format!(
                            "column '{name}': `{line}` is not a field. A column block holds \
                             query, {}",
                            PRESENTATION_FIELDS.join(", ")
                        )
                    })?;
                    if !present
                        .set(field, value)
                        .map_err(|e| format!("column '{name}': {e}"))?
                    {
                        return Err(format!(
                            "column '{name}': `{field}` is not a field. A column block holds \
                             query, {}",
                            PRESENTATION_FIELDS.join(", ")
                        ));
                    }
                }
                Some(Open::Key(key)) => key_field(key, line)?,
                None => residual.push(line.to_string()),
            }
        }
        close(&mut open, &mut spec)?;
        spec.check()?;
        Ok((spec, residual))
    }

    /// The rules that hold across directives.
    fn check(&self) -> Result<(), String> {
        let mut seen: Vec<&str> = Vec::new();
        for c in &self.columns {
            if seen.contains(&c.name.as_str()) {
                return Err(format!("column '{}' is declared twice", c.name));
            }
            seen.push(&c.name);
        }
        for label in &self.pivot {
            if self.group_by.contains(label) {
                return Err(format!(
                    "label `{label}` is in both `group_by` and `pivot`: a label is down \
                     the table or across it, not both"
                ));
            }
        }
        if self.transpose && !self.pivot.is_empty() {
            return Err(
                "`transpose` and `pivot` are not combined: a turned table already has its \
                 `group_by` labels across the top"
                    .into(),
            );
        }
        if self.transpose && self.state_query.is_some() {
            return Err(
                "`transpose` and `state` are not combined: `state` adds a column of words \
                 beside each row, and a turned table has measures for rows"
                    .into(),
            );
        }
        let mut keyed: Vec<&str> = Vec::new();
        for key in &self.keys {
            if keyed.contains(&key.label.as_str()) {
                return Err(format!("`key {}` is declared twice", key.label));
            }
            keyed.push(&key.label);
        }
        Ok(())
    }

    /// Every `key` block names a label the table lays out.
    fn check_keys(&self) -> Result<(), String> {
        for key in &self.keys {
            if !self.group_by.contains(&key.label) && !self.pivot.contains(&key.label) {
                return Err(format!(
                    "`key {}` names a label that is in neither `group_by` nor `pivot`, \
                     so it would change nothing",
                    key.label
                ));
            }
        }
        Ok(())
    }
}

/// A table's body with the labels of the views it takes written into
/// its `group_by:`, ahead of the labels it names itself (SRD-113).
///
/// The first `group_by:` line takes them; a body with none gets one
/// as its first line. A label the body already names is kept once,
/// in the view's place. Every reader of the body after this sees an
/// ordinary table.
pub fn under_view(body: &str, view_labels: &[String]) -> String {
    if view_labels.is_empty() {
        return body.to_string();
    }
    let keyed = |own: &str| {
        let mut labels: Vec<String> = view_labels.to_vec();
        for label in label_list(own) {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
        format!("group_by: {}", labels.join(", "))
    };
    let mut written = false;
    let mut lines: Vec<String> = Vec::new();
    for line in body.lines() {
        match line.trim().strip_prefix("group_by:") {
            Some(own) if !written => {
                written = true;
                lines.push(keyed(own));
            }
            _ => lines.push(line.to_string()),
        }
    }
    if !written {
        lines.insert(0, keyed(""));
    }
    lines.join("\n")
}

/// Finish the open block into the spec.
fn close(open: &mut Option<Open>, spec: &mut TableSpec) -> Result<(), String> {
    match open.take() {
        None => {}
        Some(Open::Column {
            name,
            query,
            present,
        }) => {
            let query = query.ok_or_else(|| {
                format!("column '{name}' has no `query:` line; a column is an expression")
            })?;
            spec.columns.push(ColumnSpec {
                name,
                query,
                present,
            });
        }
        Some(Open::Key(key)) => spec.keys.push(key),
    }
    Ok(())
}

/// `column <name>:` and `key <label>:`. Returns the name, which is
/// empty when none was written.
fn block_header<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(keyword)?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let name = rest.strip_suffix(':').unwrap_or(rest).trim();
    // A block header is one word: `column of numbers: 3` is not one.
    if name.contains(char::is_whitespace) {
        return None;
    }
    Some(name)
}

/// The text after `query` and its colon, or after `query <name>`.
/// `None` when the line is not a query line at all.
fn query_payload(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("query")?;
    if let Some(after) = rest.strip_prefix(':') {
        return Some(after.trim());
    }
    // `query <col>: <expr>`, the older named form.
    if rest.starts_with(char::is_whitespace) && rest.contains(':') {
        return Some(rest.trim());
    }
    None
}

/// A `query:` line as a column of its own: named when the payload
/// opens with `<name>:`, otherwise the single anonymous column.
fn short_form_column(line: &str, payload: &str) -> Result<(String, String), String> {
    if let Some((name, expr)) = crate::model::split_named_query(payload) {
        return Ok((name, expr));
    }
    if line.starts_with("query:") {
        if payload.is_empty() {
            return Err("`query:` has no expression".into());
        }
        return Ok(("value".to_string(), payload.to_string()));
    }
    Err(format!(
        "`{line}` is not a column: write `query: <name>: <expression>`"
    ))
}

/// `field: value`, where the field is one bare word.
pub(super) fn field_line(line: &str) -> Option<(&str, &str)> {
    let (field, value) = line.split_once(':')?;
    let field = field.trim();
    if field.is_empty() || field.contains(char::is_whitespace) {
        return None;
    }
    Some((field, value.trim()))
}

/// One line of a `key` block.
fn key_field(key: &mut KeySpec, line: &str) -> Result<(), String> {
    const HOLDS: &str = "A key block holds title, unit, note and `value <as recorded>: <as shown>`";
    if let Some(rest) = line.strip_prefix("value ") {
        let (raw, shown) = split_value_line(rest).ok_or_else(|| {
            format!(
                "key '{}': `{line}` is not `value <as recorded>: <as shown>`",
                key.label
            )
        })?;
        if key.values.iter().any(|(r, _)| *r == raw) {
            return Err(format!("key '{}': value `{raw}` is named twice", key.label));
        }
        key.values.push((raw, shown));
        return Ok(());
    }
    let (field, value) = field_line(line)
        .ok_or_else(|| format!("key '{}': `{line}` is not a field. {HOLDS}", key.label))?;
    let value = unquote(value).to_string();
    match field {
        "title" => key.title = Some(value),
        "unit" => key.unit = Some(value),
        "note" => key.note = Some(value),
        _ => {
            return Err(format!(
                "key '{}': `{field}` is not a field. {HOLDS}",
                key.label
            ));
        }
    }
    Ok(())
}

/// `<as recorded>: <as shown>`, where the recorded value is quoted
/// when it holds a space or a colon.
fn split_value_line(rest: &str) -> Option<(String, String)> {
    let rest = rest.trim();
    let (raw, after) = if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let end = rest[1..].find(q)? + 1;
        (&rest[1..end], rest[end + 1..].trim_start())
    } else {
        let colon = rest.find(':')?;
        (rest[..colon].trim(), &rest[colon..])
    };
    let shown = unquote(after.strip_prefix(':')?);
    if shown.is_empty() {
        return None;
    }
    Some((raw.to_string(), shown.to_string()))
}

fn label_list(rest: &str) -> Vec<String> {
    rest.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// A `query` line whose expression is written `>-`: the line as far
/// as its last colon, to which the lines indented under it are
/// joined. `None` for any other line.
///
/// ```yaml
/// column published:
///   query: >-
///     max(published_rate) by (dataset, depth)
///     and on (dataset, depth) max(rate) by (dataset, depth)
/// ```
///
/// A report's body is one YAML string, so this is the report's own
/// folding and not YAML's; it is written the way YAML writes it.
pub(crate) fn folded_query_head(line: &str) -> Option<&str> {
    let head = line.strip_suffix(">-")?.trim_end();
    (line.starts_with("query") && head.ends_with(':')).then_some(head)
}

#[cfg(test)]
mod tests;
