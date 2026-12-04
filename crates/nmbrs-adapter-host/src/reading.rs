// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A `read:` op's reading as the op's result and as gauges (SRD-118
//! §6.6).

use nmbrs_host::snapshot::Snapshot;
use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::snapshot::{GaugeValue, MetricValue};
use serde_json::{Map, Value};

/// The reading as the op's result: one member per measure, named as
/// the measure is. A measure of the host as a whole is a number; a
/// measure with a subject is a mapping from subject to number, nested
/// once for each of the subject's labels.
pub fn body(snapshot: &Snapshot) -> Value {
    let mut root = Map::new();
    for measure in &snapshot.measures {
        let mut at = &mut root;
        let mut path = std::iter::once(measure.name)
            .chain(measure.subject.iter().map(|(_, value)| value.as_str()))
            .peekable();
        while let Some(key) = path.next() {
            if path.peek().is_none() {
                at.insert(key.to_string(), measure.value.into());
                break;
            }
            let Value::Object(inner) = at
                .entry(key.to_string())
                .or_insert_with(|| Value::Object(Map::new()))
            else {
                // A measure is either of the host or of a subject, so a
                // name never holds both a number and a mapping.
                break;
            };
            at = inner;
        }
    }
    Value::Object(root)
}

/// The reading as gauges: each measure under `host_`, labelled with
/// its subject.
pub fn gauges(snapshot: &Snapshot) -> Vec<(String, Labels, MetricValue)> {
    snapshot
        .measures
        .iter()
        .map(|measure| {
            let mut pairs = measure.subject.iter();
            let labels = match pairs.next() {
                None => Labels::empty(),
                Some((key, value)) => pairs
                    .fold(Labels::of(*key, value.as_str()), |labels, (key, value)| {
                        labels.with(*key, value.as_str())
                    }),
            };
            (
                format!("host_{}", measure.name),
                labels,
                MetricValue::Gauge(GaugeValue::new(measure.value)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmbrs_host::snapshot::Measure;
    use serde_json::json;

    fn snapshot() -> Snapshot {
        let measure = |name, subject: &[(&'static str, &str)], value| Measure {
            name,
            subject: subject.iter().map(|(k, v)| (*k, v.to_string())).collect(),
            value,
        };
        Snapshot {
            measures: vec![
                measure("ram_total_bytes", &[], 64.0),
                measure("io_write_bytes_total", &[("device", "sda")], 10.0),
                measure("io_write_bytes_total", &[("device", "sdb")], 20.0),
                measure(
                    "cgroup_io_write_bytes_total",
                    &[("cgroup", "node"), ("device", "sda")],
                    7.0,
                ),
            ],
            absent: Vec::new(),
        }
    }

    #[test]
    fn the_result_nests_a_measure_by_its_subject() {
        assert_eq!(
            body(&snapshot()),
            json!({
                "ram_total_bytes": 64.0,
                "io_write_bytes_total": { "sda": 10.0, "sdb": 20.0 },
                "cgroup_io_write_bytes_total": { "node": { "sda": 7.0 } },
            })
        );
    }

    #[test]
    fn a_gauge_is_named_under_host_and_labelled_with_its_subject() {
        let gauges = gauges(&snapshot());
        assert_eq!(gauges.len(), 4);
        assert_eq!(gauges[0].0, "host_ram_total_bytes");
        let labels = gauges[3].1.to_prometheus();
        assert_eq!(gauges[3].0, "host_cgroup_io_write_bytes_total");
        for owned in ["cgroup=\"node\"", "device=\"sda\""] {
            assert!(labels.contains(owned), "{owned} missing from {labels}");
        }
    }
}
