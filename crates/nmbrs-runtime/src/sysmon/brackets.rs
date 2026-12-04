// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A phase's own host series (SRD-118 §11).
//!
//! With `sysmon_phases=on` the sampler brackets each phase: it reads
//! the host when the phase starts and when it ends, and at every
//! sample in between. When the phase ends, the measures over exactly
//! that stretch are handed back, and the executor writes them into the
//! phase's final metrics under the phase's own labels. A reader then
//! selects a host measure of a phase as it selects any other series of
//! that phase: `phase_sysmon_cpu_util{phase="load"}`.
//!
//! The families are the sampler's with `phase_` in front, and never
//! the sampler's own names: a family that held both the session's
//! series and each phase's would hold a whole and its parts, told
//! apart by one label that a reader, or another metrics system, may
//! not take into account.
//!
//! The sampler's task owns every open bracket. A phase reaches it over
//! a channel, so nothing here is locked and nothing waits on a lock.

use std::collections::HashMap;
use std::time::Instant;

use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::snapshot::{GaugeStats, GaugeValue, MetricSet, MetricType, MetricValue};
use tokio::sync::{mpsc, oneshot};

use super::gauges::{is_level, readings, subject_labels};
use super::sampler::Previous;
use super::{SysmonConfig, SysmonSample};

/// What a phase's host family is named: the sampler's family with
/// this in front.
pub const PHASE_PREFIX: &str = "phase_";

/// One host measure of one phase.
#[derive(Debug, Clone)]
pub struct PhaseGauge {
    pub family: &'static str,
    /// One value for each of the family's subject labels.
    pub subject: Vec<String>,
    pub value: GaugeValue,
}

/// What a phase asks of the sampler's task.
pub(super) enum Cmd {
    /// Start a bracket now, and answer with its id.
    Open(oneshot::Sender<u64>),
    /// End the bracket, and answer with the phase's measures.
    Close(u64, oneshot::Sender<Vec<PhaseGauge>>),
}

/// An open bracket, held by the phase it is of.
#[derive(Debug)]
pub struct Bracket(u64);

/// The way to the sampler's task, for a phase that is starting or
/// ending. Present in a session only when `sysmon_phases=on`.
#[derive(Clone)]
pub struct PhaseBrackets {
    tx: mpsc::UnboundedSender<Cmd>,
}

impl PhaseBrackets {
    pub(super) fn channel() -> (Self, mpsc::UnboundedReceiver<Cmd>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }

    /// Start a bracket: the host is read now. `None` when the sampler
    /// has stopped.
    pub async fn open(&self) -> Option<Bracket> {
        let (reply, opened) = oneshot::channel();
        self.tx.send(Cmd::Open(reply)).ok()?;
        opened.await.ok().map(Bracket)
    }

    /// End a bracket: the host is read now, and the measures over the
    /// stretch since it was opened are returned. Empty when the
    /// sampler has stopped.
    pub async fn close(&self, bracket: Bracket) -> Vec<PhaseGauge> {
        let (reply, closed) = oneshot::channel();
        if self.tx.send(Cmd::Close(bracket.0, reply)).is_err() {
            return Vec::new();
        }
        closed.await.unwrap_or_default()
    }
}

/// A measure's identity within a bracket.
type Key = (&'static str, Vec<String>);

/// One open bracket, in the sampler's task.
struct Open {
    /// The reading the phase began with, for its measures over the
    /// whole of it.
    whole: Previous,
    /// The reading of the last sample inside the phase, for the next.
    tick: Previous,
    /// The statistics of the samples taken inside the phase so far.
    stats: HashMap<Key, GaugeStats>,
}

impl Open {
    fn fold(&mut self, sample: &SysmonSample) {
        for reading in readings(sample) {
            let seen = GaugeStats::of(reading.value);
            self.stats
                .entry((reading.family, reading.subject))
                .and_modify(|stats| *stats = stats.merged(seen))
                .or_insert(seen);
        }
    }
}

/// Every open bracket, owned by the sampler's task.
pub(super) struct Brackets {
    config: SysmonConfig,
    open: HashMap<u64, Open>,
    next: u64,
}

impl Brackets {
    pub fn new(config: SysmonConfig) -> Self {
        Self {
            config,
            open: HashMap::new(),
            next: 0,
        }
    }

    /// A sample is due: each open bracket takes one of its own, which
    /// covers only time inside its phase.
    pub fn tick(&mut self) {
        let (cats, peak) = (self.config.cats, self.config.membw_peak_bytes_per_s);
        for open in self.open.values_mut() {
            let sample = open.tick.window(cats, peak);
            open.fold(&sample);
        }
    }

    pub fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Open(reply) => {
                let id = self.next;
                self.next += 1;
                self.open.insert(
                    id,
                    Open {
                        whole: Previous::quiet(&self.config),
                        tick: Previous::quiet(&self.config),
                        stats: HashMap::new(),
                    },
                );
                // A phase that gave up waiting has no bracket.
                if reply.send(id).is_err() {
                    self.open.remove(&id);
                }
            }
            Cmd::Close(id, reply) => {
                let Some(mut open) = self.open.remove(&id) else {
                    return;
                };
                let (cats, peak) = (self.config.cats, self.config.membw_peak_bytes_per_s);
                let last = open.tick.window(cats, peak);
                open.fold(&last);
                let whole = open.whole.window(cats, peak);
                let _ = reply.send(phase_gauges(&whole, &open.stats));
            }
        }
    }
}

/// A phase's measures, from the sample that covers the whole of it
/// and the statistics of the samples taken inside it.
///
/// - A share of time or a rate: its value is the measure over the
///   whole phase, which is also its mean; its least and greatest are
///   those of the samples inside the phase.
/// - A level: its value is the reading at the phase's end, and its
///   statistics are those of the readings inside the phase.
///
/// A measure with no sample of its own inside the phase (the busiest
/// device of the whole phase need not have been the busiest of any
/// one sample) is one observation, its value.
pub(super) fn phase_gauges(
    whole: &SysmonSample,
    inside: &HashMap<Key, GaugeStats>,
) -> Vec<PhaseGauge> {
    readings(whole)
        .into_iter()
        .map(|reading| {
            let value = reading.value;
            let key = (reading.family, reading.subject);
            let stats = match inside.get(&key) {
                None => GaugeStats::of(value),
                Some(seen) if is_level(reading.family) => *seen,
                Some(seen) => GaugeStats {
                    min: seen.min.min(value),
                    max: seen.max.max(value),
                    sum: value * seen.count as f64,
                    count: seen.count,
                },
            };
            PhaseGauge {
                family: key.0,
                subject: key.1,
                value: GaugeValue::observed(value, stats),
            }
        })
        .collect()
}

/// A phase's measures as a metric set to write with the phase's final
/// metrics: each a gauge of the sampler's family named with
/// [`PHASE_PREFIX`], under `labels`, the phase's own, and its subject.
/// `None` when there is none.
pub fn frame(gauges: Vec<PhaseGauge>, labels: &Labels, now: Instant) -> Option<MetricSet> {
    if gauges.is_empty() {
        return None;
    }
    let mut out = MetricSet::at(now, std::time::Duration::ZERO);
    for gauge in gauges {
        let labelled = subject_labels(gauge.family)
            .iter()
            .zip(&gauge.subject)
            .fold(labels.clone(), |labels, (key, value)| {
                labels.with(*key, value.as_str())
            });
        out.insert_metric(
            format!("{PHASE_PREFIX}{}", gauge.family),
            MetricType::Gauge,
            labelled,
            MetricValue::Gauge(gauge.value),
            now,
        );
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(family: &'static str, subject: &[&str]) -> Key {
        (family, subject.iter().map(|s| s.to_string()).collect())
    }

    fn of<'a>(gauges: &'a [PhaseGauge], family: &str) -> &'a PhaseGauge {
        gauges
            .iter()
            .find(|g| g.family == family)
            .unwrap_or_else(|| panic!("no {family}"))
    }

    /// The phase as a whole: 40% CPU, memory at 0.6 when it ended.
    fn whole() -> SysmonSample {
        SysmonSample {
            cpu: Some(nmbrs_host::cpu::CpuReading {
                mean: 0.4,
                max_core: 0.9,
                top_core: 3,
                p25: 0.1,
                p50: 0.3,
                p75: 0.5,
                cores: 8,
            }),
            ram: Some((0.6, 0.8)),
            ..SysmonSample::default()
        }
    }

    /// A share of time is the phase's own over the whole of it, with
    /// the extremes of the samples inside; a level is its reading at
    /// the end, with the statistics of the readings inside.
    #[test]
    fn a_share_is_over_the_whole_phase_and_a_level_is_its_last_reading() {
        let mut inside = HashMap::new();
        // Three samples inside the phase: CPU at 0.2, 0.9 and 0.1.
        inside.insert(
            key("sysmon_cpu_util", &[]),
            GaugeStats {
                min: 0.1,
                max: 0.9,
                sum: 1.2,
                count: 3,
            },
        );
        inside.insert(
            key("sysmon_ram_util", &[]),
            GaugeStats {
                min: 0.5,
                max: 0.7,
                sum: 1.8,
                count: 3,
            },
        );
        let gauges = phase_gauges(&whole(), &inside);

        let cpu = &of(&gauges, "sysmon_cpu_util").value;
        assert_eq!(cpu.value, 0.4);
        assert_eq!((cpu.stats.min, cpu.stats.max), (0.1, 0.9));
        assert!(
            (cpu.stats.mean() - 0.4).abs() < 1e-12,
            "the mean is the phase's own"
        );

        let ram = &of(&gauges, "sysmon_ram_util").value;
        assert_eq!(ram.value, 0.6);
        assert_eq!((ram.stats.min, ram.stats.max), (0.5, 0.7));
        assert!((ram.stats.mean() - 0.6).abs() < 1e-12);

        // The hottest core of the whole phase had no sample of its own.
        let hottest = of(&gauges, "sysmon_cpu_core_max");
        assert_eq!(hottest.subject, vec!["3".to_string()]);
        assert_eq!(hottest.value.stats, GaugeStats::of(0.9));
    }

    /// A measure is written under the phase's labels and its subject's.
    #[test]
    fn a_measure_is_labelled_with_the_phase_and_its_subject() {
        let gauges = phase_gauges(&whole(), &HashMap::new());
        let labels = Labels::of("session", "s").with("phase", "load");
        let frame = frame(gauges, &labels, Instant::now()).unwrap();
        assert!(frame.family("sysmon_cpu_core_max").is_none());
        let family = frame.family("phase_sysmon_cpu_core_max").unwrap();
        let written = family.metrics().next().unwrap().labels().to_prometheus();
        for owned in ["phase=\"load\"", "session=\"s\"", "core=\"3\""] {
            assert!(written.contains(owned), "{owned} missing from {written}");
        }
        assert!(super::frame(Vec::new(), &labels, Instant::now()).is_none());
    }
}
