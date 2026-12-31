// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The title of a plot's axis (SRD-116 §5).
//!
//! An axis title is never a raw expression. It is, in order: the text
//! the plot gives it; else the legend of the axis's single series;
//! else the metric family the axis reads, with underscores as spaces,
//! the families of an axis with several queries joined by commas. The
//! unit follows in parentheses, once; on an axis displayed in a time
//! unit a family is named without the unit its name states, so that
//! `phase_duration_ns` in milliseconds reads `phase duration (ms)`.

use nmbrs_workload::report::present::TimeUnitName;

use super::{expand_legend_template, metric_name_from_query, parse_series_key_to_labels};

/// What a plot says of one axis.
pub(super) struct AxisTitle<'a> {
    /// The title the plot gives: `y-labels`, `yN-label`, `x-legend`.
    pub(super) label: Option<&'a str>,
    /// Each query on the axis, with its legend template when it has one.
    pub(super) queries: Vec<(&'a str, Option<&'a str>)>,
    /// The key of the axis's series, when it draws exactly one.
    pub(super) lone_series: Option<&'a str>,
    /// The unit the axis is displayed in.
    pub(super) unit: Option<&'a str>,
    /// What to call an axis nothing above names: `y2`, or the metric
    /// of a plot that has no query.
    pub(super) fallback: &'a str,
}

impl AxisTitle<'_> {
    /// The title, with the unit.
    pub(super) fn text(&self) -> String {
        let title = self.named().unwrap_or_else(|| self.fallback.to_string());
        match self.unit {
            Some(unit) if !title.ends_with(&format!("({unit})")) => format!("{title} ({unit})"),
            _ => title,
        }
    }

    fn named(&self) -> Option<String> {
        if let Some(label) = self.label {
            return Some(label.to_string());
        }
        // The legend of the single series. A template with a
        // placeholder names a series only once the series is known.
        if let [(_, Some(template))] = self.queries.as_slice() {
            if !template.contains('[') {
                return Some(template.to_string());
            }
            if let Some(key) = self.lone_series {
                return Some(expand_legend_template(
                    template,
                    &parse_series_key_to_labels(key),
                ));
            }
        }
        let converted = self
            .unit
            .is_some_and(|unit| TimeUnitName::parse(unit).is_some());
        let mut families: Vec<String> = Vec::new();
        for (query, _) in &self.queries {
            for family in families_of(query, converted) {
                if !families.contains(&family) {
                    families.push(family);
                }
            }
        }
        (!families.is_empty()).then(|| families.join(", "))
    }
}

/// The metric family a query reads, as a title: underscores as spaces.
pub(super) fn family_title(query: &str) -> Option<String> {
    metric_name_from_query(query).map(|name| name.replace('_', " "))
}

/// Every metric family a query reads, as titles. A query the MetricsQL
/// parser does not read gives the one [`family_title`] finds. On an
/// axis `converted` to a time unit, a name drops the unit it states.
fn families_of(query: &str, converted: bool) -> Vec<String> {
    let titled = |name: &str| -> String {
        let name = if converted {
            crate::time_unit::name_without_unit(name)
        } else {
            name
        };
        name.replace('_', " ")
    };
    match nmbrs_metricsql::parse(query) {
        Ok(mut parsed) => nmbrs_metricsql::operand_rewrite::metric_names(&mut parsed)
            .iter()
            .map(|name| titled(name))
            .collect(),
        Err(_) => metric_name_from_query(query)
            .map(|name| titled(&name))
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn title<'a>(
        label: Option<&'a str>,
        queries: Vec<(&'a str, Option<&'a str>)>,
        lone_series: Option<&'a str>,
        unit: Option<&'a str>,
    ) -> String {
        AxisTitle {
            label,
            queries,
            lone_series,
            unit,
            fallback: "y2",
        }
        .text()
    }

    #[test]
    fn the_plots_own_text_comes_first() {
        assert_eq!(
            title(
                Some("Latency"),
                vec![("avg(service_ns)", Some("p50"))],
                None,
                Some("ms")
            ),
            "Latency (ms)"
        );
    }

    #[test]
    fn a_single_series_gives_its_legend() {
        assert_eq!(
            title(None, vec![("avg(service_ns)", Some("p50"))], None, None),
            "p50"
        );
        assert_eq!(
            title(
                None,
                vec![("avg(service_ns) by (k)", Some("k=[k]"))],
                Some("k=10"),
                None
            ),
            "k=10"
        );
    }

    #[test]
    fn a_template_with_several_series_is_not_a_title() {
        assert_eq!(
            title(
                None,
                vec![("avg(service_ns) by (k)", Some("k=[k]"))],
                None,
                None
            ),
            "service ns"
        );
    }

    #[test]
    fn the_family_is_read_from_the_query_and_never_shown_raw() {
        assert_eq!(
            title(
                None,
                vec![("avg(cycles_servicetime_p99{phase=\"x\"}) by (conc)", None)],
                None,
                None
            ),
            "cycles servicetime p99"
        );
    }

    #[test]
    fn several_queries_are_several_families_each_once() {
        assert_eq!(
            title(
                None,
                vec![
                    ("avg(read_p50) by (conc)", Some("p50")),
                    ("avg(read_p99) by (conc)", Some("p99")),
                    ("max(read_p99) by (conc)", None),
                ],
                None,
                Some("ms"),
            ),
            "read p50, read p99 (ms)"
        );
    }

    #[test]
    fn a_rollup_is_not_the_family() {
        assert_eq!(
            title(
                None,
                vec![(
                    "max(max_over_time(cycles_total{phase=\"p\"}[30d])) by (depth)",
                    None
                )],
                None,
                None
            ),
            "cycles total"
        );
    }

    #[test]
    fn a_family_does_not_state_the_unit_the_axis_converts_from() {
        let query = "max(phase_duration_ns{phase=\"p\"}) by (depth)";
        assert_eq!(
            title(None, vec![(query, None)], None, Some("ms")),
            "phase duration (ms)"
        );
        // Not converted: the stored unit is the truth, and stays.
        assert_eq!(
            title(None, vec![(query, None)], None, None),
            "phase duration ns"
        );
        assert_eq!(
            title(None, vec![(query, None)], None, Some("as stored")),
            "phase duration ns (as stored)"
        );
    }

    #[test]
    fn a_ratio_reads_two_families() {
        assert_eq!(
            title(
                None,
                vec![("sum(errors) / sum(ops_total)", None)],
                None,
                Some("%")
            ),
            "errors, ops total (%)"
        );
    }

    #[test]
    fn an_axis_with_nothing_to_read_is_called_by_its_fallback() {
        assert_eq!(title(None, vec![("1 + 1", None)], None, None), "y2");
    }

    #[test]
    fn a_title_that_states_the_unit_does_not_get_it_twice() {
        assert_eq!(
            title(Some("Latency (ms)"), vec![], None, Some("ms")),
            "Latency (ms)"
        );
    }
}
