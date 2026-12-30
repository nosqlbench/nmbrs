// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Reference values: figures a report stands beside but did not
//! measure, declared as series (SRD-116 §12).
//!
//! ```yaml
//! report:
//!   reference: |
//!     published_qps{dataset="example",in_flight="1"} 148
//!     published_qps{dataset="example",in_flight="4"} 847
//! ```
//!
//! Each line is one sample in the Prometheus text format: a metric
//! name, labels, a number. The report's expressions read these by
//! name exactly as they read recorded series, so a comparison is an
//! ordinary column and a ratio is ordinary arithmetic. This module
//! only parses the block; the renderer puts the series in front of
//! the query engine.

use serde::{Deserialize, Serialize};

/// The key a session stores its report's reference block under.
pub const STORED_KEY: &str = "report_reference";

/// One declared reference value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReferenceSeries {
    /// The metric name the report's expressions read it by.
    pub name: String,
    /// Its labels, in the order written.
    pub labels: Vec<(String, String)>,
    /// The value it holds over the whole span of a report.
    pub value: f64,
}

impl ReferenceSeries {
    /// The line this series is written as.
    pub fn to_line(&self) -> String {
        let mut out = self.name.clone();
        if !self.labels.is_empty() {
            out.push('{');
            for (i, (k, v)) in self.labels.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&v.replace('\\', "\\\\").replace('"', "\\\""));
                out.push('"');
            }
            out.push('}');
        }
        out.push(' ');
        out.push_str(&self.value.to_string());
        out
    }
}

/// The block as text, one series per line: the form it is stored in.
pub fn to_text(series: &[ReferenceSeries]) -> String {
    series
        .iter()
        .map(ReferenceSeries::to_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parse a `reference:` block.
///
/// A line that does not parse is an error naming its line number and
/// what was expected there. Two lines for one series are an error
/// too: a reference that says two things says nothing.
pub fn parse_reference(text: &str) -> Result<Vec<ReferenceSeries>, String> {
    let mut out: Vec<ReferenceSeries> = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let series = parse_line(line).map_err(|e| format!("line {line_no}: {e} (`{line}`)"))?;
        let same = |a: &ReferenceSeries| {
            a.name == series.name && {
                let mut x = a.labels.clone();
                let mut y = series.labels.clone();
                x.sort();
                y.sort();
                x == y
            }
        };
        if out.iter().any(same) {
            return Err(format!(
                "line {line_no}: `{}` is declared twice with the same labels",
                series.name
            ));
        }
        out.push(series);
    }
    Ok(out)
}

fn parse_line(line: &str) -> Result<ReferenceSeries, String> {
    let name_end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(line.len());
    let name = &line[..name_end];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return Err("a line begins with a metric name".into());
    }
    let mut rest = &line[name_end..];
    let mut labels: Labels = Vec::new();
    if let Some(inner_start) = rest.strip_prefix('{') {
        let (parsed, after) = parse_labels(inner_start)?;
        labels = parsed;
        rest = after;
    }
    if !rest.starts_with(char::is_whitespace) {
        return Err("the value follows the name and its labels after a space".into());
    }
    let value_text = rest.trim();
    let value: f64 = value_text
        .parse()
        .map_err(|_| format!("`{value_text}` is not a number"))?;
    if !value.is_finite() {
        return Err(format!("`{value_text}` is not a finite number"));
    }
    Ok(ReferenceSeries {
        name: name.to_string(),
        labels,
        value,
    })
}

/// A series' labels, in the order written.
type Labels = Vec<(String, String)>;

/// Parse `k="v",k2="v2"}` and return the labels and what follows the
/// closing brace.
fn parse_labels(mut s: &str) -> Result<(Labels, &str), String> {
    let mut labels: Labels = Vec::new();
    loop {
        s = s.trim_start();
        if let Some(after) = s.strip_prefix('}') {
            return Ok((labels, after));
        }
        let key_end = s
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(s.len());
        let key = &s[..key_end];
        if key.is_empty() {
            return Err("a label is `name=\"value\"`".into());
        }
        s = s[key_end..].trim_start();
        s = s
            .strip_prefix('=')
            .ok_or_else(|| format!("label `{key}` has no `=`"))?
            .trim_start();
        s = s
            .strip_prefix('"')
            .ok_or_else(|| format!("the value of label `{key}` is in double quotes"))?;
        let mut value = String::new();
        let mut chars = s.char_indices();
        let end = loop {
            match chars.next() {
                None => return Err(format!("the value of label `{key}` is not closed")),
                Some((i, '"')) => break i,
                Some((_, '\\')) => match chars.next() {
                    Some((_, 'n')) => value.push('\n'),
                    Some((_, c)) => value.push(c),
                    None => return Err(format!("the value of label `{key}` is not closed")),
                },
                Some((_, c)) => value.push(c),
            }
        };
        if labels.iter().any(|(k, _)| k == key) {
            return Err(format!("label `{key}` is given twice"));
        }
        labels.push((key.to_string(), value));
        s = s[end + 1..].trim_start();
        if let Some(after) = s.strip_prefix(',') {
            s = after;
        } else if !s.starts_with('}') {
            return Err("labels are separated by `,` and closed by `}`".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_series_of_one_value_each() {
        let got = parse_reference(
            "# published figures\n\
             published_qps{dataset=\"example\",in_flight=\"1\"} 148\n\
             \n\
             published_recall{dataset=\"example\", rerank_k=\"400\"} 0.9929\n\
             published_total 3\n",
        )
        .unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].name, "published_qps");
        assert_eq!(
            got[0].labels,
            [
                ("dataset".to_string(), "example".to_string()),
                ("in_flight".to_string(), "1".to_string())
            ]
        );
        assert_eq!(got[0].value, 148.0);
        assert_eq!(got[1].value, 0.9929);
        assert!(got[2].labels.is_empty());
    }

    #[test]
    fn the_stored_text_reads_back_as_the_same_series() {
        let series = parse_reference("a{k=\"x \\\"y\\\" z\",j=\"1\"} 2.5\nb 7\n").unwrap();
        assert_eq!(parse_reference(&to_text(&series)).unwrap(), series);
    }

    #[test]
    fn a_line_that_does_not_parse_names_its_number() {
        let err = parse_reference("ok 1\nbroken{k=v} 2\n").unwrap_err();
        assert!(err.starts_with("line 2:"), "{err}");
        assert!(err.contains("double quotes"), "{err}");
        assert!(parse_reference("a{k=\"v\"} many").is_err());
        assert!(parse_reference("a{k=\"v\" 3").is_err());
        assert!(parse_reference("9lives 3").is_err());
        assert!(parse_reference("a NaN").is_err());
    }

    #[test]
    fn the_reserved_keys_are_read_and_cannot_name_a_group() {
        let parse = |yaml: &str| {
            let value: serde_json::Value = serde_yaml::from_str(yaml).unwrap();
            crate::report::parse_report(&value).map(|p| p.report)
        };
        let report = parse(
            "document:\n  title: Vector search\n  frame: none\n\
             reference: |\n  published_qps{in_flight=\"1\"} 148\n\
             tables: |\n  table t:\n    query: n: max(n)\n",
        )
        .unwrap();
        assert_eq!(report.document.title.as_deref(), Some("Vector search"));
        assert_eq!(report.reference.len(), 1);
        assert_eq!(report.groups.len(), 1, "neither key is a group");

        let err = parse("reference:\n  a: 1\n").unwrap_err();
        assert!(err.contains("reserved key"), "{err}");
        let err = parse("document: |\n  table t:\n    query: n: max(n)\n").unwrap_err();
        assert!(err.contains("reserved key"), "{err}");
        let err = parse("reference: |\n  ok 1\n  broken\n").unwrap_err();
        assert!(err.starts_with("report.reference: line 2:"), "{err}");
    }

    #[test]
    fn one_series_is_declared_once() {
        let err = parse_reference("a{k=\"1\",j=\"2\"} 1\na{j=\"2\",k=\"1\"} 3\n").unwrap_err();
        assert!(err.contains("declared twice"), "{err}");
    }
}
