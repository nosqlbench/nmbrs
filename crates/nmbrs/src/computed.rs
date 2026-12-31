// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Values computed from the session, quoted in a report's words
//! (SRD-116 §3).
//!
//! `[[ <metricsql> | unit=ms precision=2 ]]` in a text body, a label
//! or the document's title is replaced by the value of the
//! expression. It is evaluated where a table column is evaluated
//! ([`ReportSource::values`]) and printed as a column of one value
//! is ([`Shown`]), so a figure in a sentence is the same figure the
//! table beside it shows.

use nmbrs_workload::report::present::Presentation;

use crate::report_source::ReportSource;
use crate::table_render::shown::Shown;

/// What is printed where a value was asked for and the session has
/// none.
const ABSENT: &str = "n/a";

/// One piece of a text: words as written, or a value to compute.
#[derive(Debug, PartialEq)]
enum Piece {
    Words(String),
    Value { expr: String, present: Presentation },
}

/// Whether `text` asks for any computed value.
pub(crate) fn has_values(text: &str) -> bool {
    text.contains("[[")
}

/// Replace every `[[ … ]]` in `text` with its value.
///
/// `what` names the place the text is in, for messages. An
/// expression must yield one value: more than one series is an
/// error that lists the label sets returned, because nothing is
/// picked for the author. No series renders `n/a` and is reported as
/// a warning: a section may be about a scenario that did not run.
///
/// `source` is `None` when the session has recorded nothing yet;
/// every value is then absent.
pub(crate) fn expand(
    text: &str,
    source: Option<&ReportSource>,
    what: &str,
) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    for piece in pieces(text).map_err(|e| format!("{what}: {e}"))? {
        match piece {
            Piece::Words(words) => out.push_str(&words),
            Piece::Value { expr, present } => {
                out.push_str(&value(&expr, &present, source, what)?);
            }
        }
    }
    Ok(out)
}

fn value(
    expr: &str,
    present: &Presentation,
    source: Option<&ReportSource>,
    what: &str,
) -> Result<String, String> {
    let absent = |why: &str| {
        eprintln!("nmbrs report: {what}: `[[ {expr} ]]` {why}; it reads `{ABSENT}`");
        Ok(ABSENT.to_string())
    };
    let Some(source) = source else {
        return absent("has no session samples to read");
    };
    let series = source
        .values(expr)
        .map_err(|e| format!("{what}: `[[ {expr} ]]`: {e}"))?;
    match series.as_slice() {
        [] => absent("yielded no series"),
        [one] => match one.value {
            None => absent("yielded a series with no value"),
            Some(v) => Shown::resolve("", expr, present, &[v])
                .map(|shown| shown.lone(v))
                .map_err(|e| format!("{what}: `[[ {expr} ]]`: {e}")),
        },
        many => Err(format!(
            "{what}: `[[ {expr} ]]` yields {} series, and a quoted value is one. Add the \
             aggregation or the matchers that say which is meant. It returned: {}",
            many.len(),
            label_sets(many)
        )),
    }
}

/// The label sets of several series, as an expression that was meant
/// to yield one value is told what it yielded instead.
pub(crate) fn label_sets(series: &[crate::report_source::SeriesValue]) -> String {
    let sets: Vec<String> = series
        .iter()
        .map(|s| {
            let labels: Vec<String> = s
                .labels
                .iter()
                .filter(|(k, _)| k != "__name__")
                .map(|(k, v)| format!("{k}=\"{v}\""))
                .collect();
            format!("{{{}}}", labels.join(","))
        })
        .collect();
    sets.join(" ")
}

/// Open the session a report quotes values from, with the report's
/// reference series in front of it. `None` is a session that has
/// recorded nothing yet.
pub(crate) fn open_source(
    db_path: &std::path::Path,
    reference: &[nmbrs_workload::report::ReferenceSeries],
) -> Result<Option<ReportSource>, String> {
    ReportSource::open(
        db_path,
        nmbrs_metrics::queryapi::sqlite::ExecutionSelection::LatestPerInstance,
        reference,
    )
}

/// Fill the values quoted in each item's label and, for a text item,
/// its body. An item whose value cannot be computed is marked with
/// why, and is not rendered; the others are.
pub(crate) fn fill_items(
    items: &mut [crate::report_cmd::ResolvedItem],
    db_path: &std::path::Path,
    reference: &[nmbrs_workload::report::ReferenceSeries],
) {
    use nmbrs_workload::report::Kind;
    // An item that is split quotes a value once for each of its
    // renderings, computed for that rendering's tuple (SRD-113): its
    // label is filled where it is split, and is left as written here.
    let quotes = |item: &crate::report_cmd::ResolvedItem| {
        item.split_by.is_empty()
            && (item.label.as_deref().is_some_and(has_values)
                || (item.kind == Kind::Text && has_values(&item.body)))
    };
    if !items.iter().any(quotes) {
        return;
    }
    // One source for the whole report, opened only when some item
    // quotes a value.
    let source = if db_path.exists() {
        open_source(db_path, reference)
    } else {
        Ok(None)
    };
    for item in items.iter_mut().filter(|i| quotes(i)) {
        let what = format!("{} '{}'", item.kind.as_str(), item.name);
        let filled = source.as_ref().map_err(Clone::clone).and_then(|source| {
            let label = item
                .label
                .as_deref()
                .map(|l| expand(l, source.as_ref(), &what))
                .transpose()?;
            let body = if item.kind == Kind::Text {
                Some(expand(&item.body, source.as_ref(), &what)?)
            } else {
                None
            };
            Ok::<_, String>((label, body))
        });
        match filled {
            Ok((label, body)) => {
                item.label = label;
                if let Some(body) = body {
                    item.body = body;
                }
            }
            Err(e) => item.error = Some(e),
        }
    }
}

/// Split a text into its words and the values it asks for.
fn pieces(text: &str) -> Result<Vec<Piece>, String> {
    let mut out: Vec<Piece> = Vec::new();
    let mut words = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("[[") {
        // `\[[` is the two characters, not a value.
        if rest[..at].ends_with('\\') {
            words.push_str(&rest[..at - 1]);
            words.push_str("[[");
            rest = &rest[at + 2..];
            continue;
        }
        words.push_str(&rest[..at]);
        let inner_start = at + 2;
        let Some(len) = rest[inner_start..].find("]]") else {
            return Err(
                "`[[` opens a computed value and no `]]` closes it; write `\\[[` for the two \
                 characters"
                    .to_string(),
            );
        };
        let inner = &rest[inner_start..inner_start + len];
        let (expr, fields) = split_fields(inner);
        let expr = expr.split_whitespace().collect::<Vec<_>>().join(" ");
        if expr.is_empty() {
            return Err("`[[ ]]` holds no expression".to_string());
        }
        let present =
            Presentation::parse_inline(fields).map_err(|e| format!("`[[ {expr} ]]`: {e}"))?;
        if present.title.is_some() || present.note.is_some() {
            return Err(format!(
                "`[[ {expr} ]]`: a quoted value has no heading, so no title or note; it takes \
                 unit, stored, precision and scale"
            ));
        }
        if !words.is_empty() {
            out.push(Piece::Words(std::mem::take(&mut words)));
        }
        out.push(Piece::Value { expr, present });
        rest = &rest[inner_start + len + 2..];
    }
    words.push_str(rest);
    if !words.is_empty() {
        out.push(Piece::Words(words));
    }
    Ok(out)
}

/// Split `<expr> | <fields>` at the last `|` outside quotes. A `|`
/// inside a quoted matcher (`{phase=~"a|b"}`) is part of the
/// expression.
fn split_fields(inner: &str) -> (&str, &str) {
    let mut quote: Option<char> = None;
    let mut last_bar: Option<usize> = None;
    let mut escaped = false;
    for (i, c) in inner.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(_), '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '|') => last_bar = Some(i),
            _ => {}
        }
    }
    match last_bar {
        Some(i) => (&inner[..i], &inner[i + 1..]),
        None => (inner, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_words_and_the_values_it_asks_for() {
        let got = pieces(
            "Peaks at [[ max(rate{phase=~\"a|b\"}) | precision=0 ]] QPS, p99 \
             [[avg(p99_ns)|unit=ms precision=2]].",
        )
        .unwrap();
        assert_eq!(got.len(), 5);
        assert_eq!(got[0], Piece::Words("Peaks at ".into()));
        let Piece::Value { expr, present } = &got[1] else {
            panic!("{got:?}")
        };
        assert_eq!(expr, "max(rate{phase=~\"a|b\"})");
        assert_eq!(present.precision, Some(0));
        let Piece::Value { expr, present } = &got[3] else {
            panic!("{got:?}")
        };
        assert_eq!(expr, "avg(p99_ns)");
        assert_eq!(present.unit.as_deref(), Some("ms"));
        assert_eq!(got[4], Piece::Words(".".into()));
    }

    #[test]
    fn an_expression_may_span_lines() {
        let got = pieces("[[ max(a)\n   / max(b) ]]").unwrap();
        assert_eq!(
            got,
            [Piece::Value {
                expr: "max(a) / max(b)".into(),
                present: Presentation::default()
            }]
        );
    }

    #[test]
    fn an_escaped_opener_is_two_characters() {
        assert_eq!(
            pieces("an array \\[[1, 2], [3]] stays").unwrap(),
            [Piece::Words("an array [[1, 2], [3]] stays".into())]
        );
        assert!(!has_values("no values here"));
    }

    #[test]
    fn what_is_not_a_value_is_refused() {
        assert!(
            pieces("open [[ max(x)")
                .unwrap_err()
                .contains("no `]]` closes it")
        );
        assert!(pieces("[[  ]]").unwrap_err().contains("no expression"));
        let err = pieces("[[ max(x) | title=Peak ]]").unwrap_err();
        assert!(err.contains("title"), "{err}");
    }

    #[test]
    fn with_no_session_a_value_is_absent() {
        assert_eq!(
            expand("p99 is [[ avg(p99_ns) | unit=ms ]].", None, "text 'x'").unwrap(),
            "p99 is n/a."
        );
    }
}
