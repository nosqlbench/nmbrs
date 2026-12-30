// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The values of a table, before they are laid out: what each
//! declared column holds for each row, and for each value of the
//! pivot labels when the column is spread across them (SRD-116 §9,
//! §10).

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use nmbrs_workload::report::table_spec::{ColumnSpec, TableSpec};

use super::order::natural_cmp_one;
use super::shown::Shown;
use crate::report_source::{ReportSource, SeriesValue};

/// The values of a tuple of labels, in the labels' order. A label a
/// series does not carry reads as the empty string.
pub(crate) type Tuple = Vec<String>;

/// One declared column's values.
pub(crate) struct ColumnCells<'a> {
    /// What the workload declared.
    pub spec: &'a ColumnSpec,
    /// How its values are printed.
    pub shown: Shown,
    /// The pivot tuples this column is drawn for, in order. Empty
    /// for a column that is drawn once: a table with no `pivot`, or
    /// a column whose results do not carry a pivot label.
    pub pivots: Vec<Tuple>,
    cells: HashMap<(Tuple, Option<Tuple>), Option<f64>>,
}

impl ColumnCells<'_> {
    /// The column's value for one row, under one pivot tuple when
    /// the column is spread.
    pub(crate) fn value(&self, row: &Tuple, pivot: Option<&Tuple>) -> Option<f64> {
        self.cells
            .get(&(row.clone(), pivot.cloned()))
            .copied()
            .flatten()
    }
}

/// Every value of a table.
pub(crate) struct Grid<'a> {
    /// The table's declaration.
    pub spec: &'a TableSpec,
    /// Its columns, in declaration order.
    pub columns: Vec<ColumnCells<'a>>,
    /// Its rows, in the order they are drawn.
    pub rows: Vec<Tuple>,
    /// The rows a `state:` expression yielded a value for; `None`
    /// when the table declares none.
    pub complete: Option<HashSet<Tuple>>,
    /// What a reader of the table should be told about it.
    pub warnings: Vec<String>,
}

impl<'a> Grid<'a> {
    /// Evaluate every column of `spec` against `source`.
    pub(crate) fn build(
        source: &ReportSource,
        spec: &'a TableSpec,
        table_name: &str,
    ) -> Result<Self, String> {
        let mut warnings: Vec<String> = Vec::new();
        let mut rows: BTreeSet<Tuple> = BTreeSet::new();
        let mut columns: Vec<ColumnCells<'a>> = Vec::with_capacity(spec.columns.len());
        // How many series carried each `group_by` label, over every
        // column, and the labels the results carry at all.
        let mut group_hits: BTreeMap<&str, usize> = BTreeMap::new();
        let mut labels_present: BTreeSet<String> = BTreeSet::new();
        let mut series_seen = 0usize;
        let mut any_spread = false;

        for column in &spec.columns {
            let series = source
                .values(&column.query)
                .map_err(|e| format!("column `{}`: {e}", column.name))?;
            series_seen += series.len();
            for s in &series {
                labels_present.extend(s.labels.iter().map(|(k, _)| k.clone()));
                for key in &spec.group_by {
                    if s.label(key).is_some() {
                        *group_hits.entry(key.as_str()).or_insert(0) += 1;
                    }
                }
            }

            // A column is spread when its own results carry a pivot
            // label. One that carries none is a single figure for the
            // row (a reference, a ratio of two states) and is drawn
            // once beside the ones that are spread.
            let carries_pivot = |s: &SeriesValue| spec.pivot.iter().any(|p| s.label(p).is_some());
            let spread = series.iter().any(carries_pivot);
            any_spread |= spread;
            if spread {
                let without = series.iter().filter(|s| !carries_pivot(s)).count();
                if without > 0 {
                    warnings.push(format!(
                        "table '{table_name}' column `{}` is spread across `{}`, but {without} \
                         of its {} result series carry no such label; they are drawn under an \
                         empty heading.",
                        column.name,
                        spec.pivot.join(", "),
                        series.len()
                    ));
                }
            }

            let mut cells: HashMap<(Tuple, Option<Tuple>), Option<f64>> = HashMap::new();
            let mut pivots: BTreeSet<Tuple> = BTreeSet::new();
            let mut crowded = 0usize;
            for s in &series {
                let row = tuple_of(s, &spec.group_by);
                let pivot = spread.then(|| tuple_of(s, &spec.pivot));
                if let Some(p) = &pivot {
                    pivots.insert(p.clone());
                }
                rows.insert(row.clone());
                if cells.insert((row, pivot), s.value).is_some() {
                    crowded += 1;
                }
            }
            if crowded > 0 {
                warnings.push(format!(
                    "table '{table_name}' column `{}`: {crowded} result series landed in a \
                     cell another series already filled, and the cell shows the last of them. \
                     The expression keeps a label the table does not lay out; aggregate it \
                     away, or name it in `group_by` or `pivot`.",
                    column.name
                ));
            }

            let values: Vec<f64> = cells.values().filter_map(|v| *v).collect();
            let shown = Shown::resolve(&column.name, &column.query, &column.present, &values)
                .map_err(|e| format!("column `{}`: {e}", column.name))?;
            let mut pivots: Vec<Tuple> = pivots.into_iter().collect();
            pivots.sort_by(|a, b| cmp_tuples(spec, &spec.pivot, a, b));
            columns.push(ColumnCells {
                spec: column,
                shown,
                pivots,
                cells,
            });
        }

        // A `group_by` label that no result carries is almost always
        // a rename or a typo, and it fails quietly: a missing label
        // reads as "", so every series lands in one row that looks
        // like data. Listing the labels the session has is the half
        // that helps: seeing `p` beside a `group_by: part` is the
        // whole diagnosis. A warning, not an error: mid-run a metric
        // may not have been emitted yet, and a table that renders
        // with a caveat beats one that refuses.
        let session_labels = |fallback: &BTreeSet<String>| {
            let keys = source.session_label_keys();
            if keys.is_empty() {
                fallback.iter().cloned().collect::<Vec<_>>().join(", ")
            } else {
                keys.join(", ")
            }
        };
        for key in &spec.group_by {
            match group_hits.get(key.as_str()).copied().unwrap_or(0) {
                0 => warnings.push(format!(
                    "table '{table_name}' groups by `{key}`, but no result series carries \
                     that label; {series_seen} series collapsed into {} row(s). Labels in \
                     this session: {}",
                    rows.len(),
                    session_labels(&labels_present)
                )),
                hits if hits < series_seen => warnings.push(format!(
                    "table '{table_name}' groups by `{key}`, but only {hits} of {series_seen} \
                     result series carry it; the rest are grouped under an empty key."
                )),
                _ => {}
            }
        }
        if !spec.pivot.is_empty() && !any_spread {
            warnings.push(format!(
                "table '{table_name}' lays `{}` across its columns, but no result series \
                 carries that label, so no column is spread. Labels in this session: {}",
                spec.pivot.join(", "),
                session_labels(&labels_present)
            ));
        }

        // Completion state per row (`state: <expr>`). Evaluated like
        // a column but never shown as one: a value means the row
        // finished, none means it is still going. Presence is the
        // test, not a threshold on progress, because a progress gauge
        // keeps its last polled value after the work ends and can sit
        // below 100 on a row that completed.
        let complete = match &spec.state_query {
            None => None,
            Some(expr) => {
                let series = source.values(expr).map_err(|e| format!("state: {e}"))?;
                Some(
                    series
                        .iter()
                        .filter(|s| s.value.is_some())
                        .map(|s| tuple_of(s, &spec.group_by))
                        .collect(),
                )
            }
        };

        let mut rows: Vec<Tuple> = rows.into_iter().collect();
        rows.sort_by(|a, b| cmp_tuples(spec, &spec.group_by, a, b));
        Ok(Self {
            spec,
            columns,
            rows,
            complete,
            warnings,
        })
    }

    /// The text shown for one value of a label (§9).
    pub(crate) fn shown_value<'v>(&'v self, label: &str, recorded: &'v str) -> &'v str {
        match self.spec.key(label) {
            Some(key) => key.shown(recorded),
            None => recorded,
        }
    }
}

fn tuple_of(series: &SeriesValue, labels: &[String]) -> Tuple {
    labels
        .iter()
        .map(|l| series.label(l).unwrap_or("").to_string())
        .collect()
}

/// Order two tuples of the same labels: label by label, a value the
/// label's `key` block names before one it does not, in the order
/// named; then natural order, so `1, 2, 4, 16` and not `1, 16, 2, 4`.
fn cmp_tuples(spec: &TableSpec, labels: &[String], a: &Tuple, b: &Tuple) -> Ordering {
    for (i, label) in labels.iter().enumerate() {
        let (x, y) = (a[i].as_str(), b[i].as_str());
        let by_rank = match spec.key(label) {
            Some(key) => key.rank(x).cmp(&key.rank(y)),
            None => Ordering::Equal,
        };
        let ord = by_rank.then_with(|| natural_cmp_one(x, y));
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(body: &str) -> TableSpec {
        TableSpec::parse(body).unwrap().0
    }

    fn t(values: &[&str]) -> Tuple {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn named_values_come_first_in_the_order_named() {
        let spec = spec(
            "group_by: state, depth\n\
             key state:\n  value live: Live\n  value compacted: Compacted\n\
             query: n: max(n) by (state, depth)\n",
        );
        let mut rows = vec![
            t(&["compacted", "16"]),
            t(&["other", "2"]),
            t(&["live", "16"]),
            t(&["compacted", "2"]),
            t(&["live", "2"]),
        ];
        let labels = spec.group_by.clone();
        rows.sort_by(|a, b| cmp_tuples(&spec, &labels, a, b));
        assert_eq!(
            rows,
            [
                t(&["live", "2"]),
                t(&["live", "16"]),
                t(&["compacted", "2"]),
                t(&["compacted", "16"]),
                t(&["other", "2"]),
            ]
        );
    }
}
