// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The sampler's gauges (SRD-118 §4): which families each category
//! publishes, and writing a sample to them.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use nmbrs_metrics::component::Component;
use nmbrs_metrics::instruments::gauge::ValueGauge;

use nmbrs_host::category::Categories;

use super::SysmonSample;

/// One gauge family the sampler publishes.
pub struct Family {
    pub name: &'static str,
    /// True when the category that publishes it is enabled.
    enabled: fn(&Categories) -> bool,
    /// The labels its series are told apart by, outermost first, for
    /// a family with one series per device, core, mount, interface,
    /// process or control group. Empty for a family that describes
    /// the host as a whole.
    pub subject: &'static [&'static str],
}

const fn host(name: &'static str, enabled: fn(&Categories) -> bool) -> Family {
    Family {
        name,
        enabled,
        subject: &[],
    }
}

const fn per(
    name: &'static str,
    subject: &'static [&'static str],
    enabled: fn(&Categories) -> bool,
) -> Family {
    Family {
        name,
        enabled,
        subject,
    }
}

/// A control group's I/O is told apart by the group and the device.
const GROUP_DEVICE: &[&str] = &["cgroup", "device"];

/// Every family, by category. This table is what is registered, and
/// SRD-118 §4 lists the same families.
pub const FAMILIES: &[Family] = &[
    host("sysmon_cpu_util", |c| c.cpu),
    host("sysmon_cpu_core_p25", |c| c.cpu),
    host("sysmon_cpu_core_p50", |c| c.cpu),
    host("sysmon_cpu_core_p75", |c| c.cpu),
    per("sysmon_cpu_core_max", &["core"], |c| c.cpu),
    per("sysmon_io_util", &["device"], |c| c.io),
    per("sysmon_io_read_bytes_per_s", &["device"], |c| c.io),
    per("sysmon_io_write_bytes_per_s", &["device"], |c| c.io),
    per("sysmon_io_read_ops_per_s", &["device"], |c| c.io),
    per("sysmon_io_write_ops_per_s", &["device"], |c| c.io),
    host("sysmon_ram_util", |c| c.ram),
    host("sysmon_ram_util_cached", |c| c.ram),
    host("sysmon_rambw_util", |c| c.rambw),
    per("sysmon_storage_util", &["mount"], |c| c.storage),
    per("sysmon_net_rx_bytes_per_s", &["iface"], |c| c.net),
    per("sysmon_net_tx_bytes_per_s", &["iface"], |c| c.net),
    host("sysmon_pressure_cpu", |c| c.pressure),
    host("sysmon_pressure_mem", |c| c.pressure),
    host("sysmon_pressure_mem_full", |c| c.pressure),
    host("sysmon_pressure_io", |c| c.pressure),
    host("sysmon_pressure_io_full", |c| c.pressure),
    per("sysmon_proc_cpu_cores", &["proc"], |c| c.proc),
    per("sysmon_proc_rss_bytes", &["proc"], |c| c.proc),
    per("sysmon_proc_threads", &["proc"], |c| c.proc),
    per("sysmon_proc_read_bytes_per_s", &["proc"], |c| c.proc),
    per("sysmon_proc_write_bytes_per_s", &["proc"], |c| c.proc),
    per("sysmon_cgroup_cpu_cores", &["cgroup"], |c| c.cgroup),
    per("sysmon_cgroup_mem_bytes", &["cgroup"], |c| c.cgroup),
    per("sysmon_cgroup_io_read_bytes_per_s", GROUP_DEVICE, |c| {
        c.cgroup
    }),
    per("sysmon_cgroup_io_write_bytes_per_s", GROUP_DEVICE, |c| {
        c.cgroup
    }),
    per("sysmon_cgroup_io_read_ops_per_s", GROUP_DEVICE, |c| {
        c.cgroup
    }),
    per("sysmon_cgroup_io_write_ops_per_s", GROUP_DEVICE, |c| {
        c.cgroup
    }),
];

/// A gauge family whose series are one-per-SUBJECT — the device, core, or
/// mount the measurement is about. Each distinct subject value materialises
/// a dimensional cell under the session component
/// ([`nmbrs_metrics::cells::resolve_under`]) and registers the family there
/// once; after that a sample is a hash lookup and a `set`.
///
/// This is what "submitted to metrics with the appropriate dimensional
/// labels, keyed by the session component" means concretely:
/// `sysmon_io_util{session="…",device="nvme1n1"}` — the subject is a label,
/// the cell refines the session's identity, and a sweep that shifts between
/// devices yields one honestly-labeled series per device rather than one
/// anonymous series whose subject silently changes.
struct SubjectGauge {
    family: &'static str,
    /// The dimensions this family's subject occupies (`device`, `core`,
    /// `mount`; `cgroup` and `device` together).
    label_keys: &'static [&'static str],
    parent: Arc<RwLock<Component>>,
    /// Instruments already materialised, by subject values.
    instances: std::collections::HashMap<Vec<String>, Arc<ValueGauge>>,
}

impl SubjectGauge {
    fn new(
        family: &'static str,
        label_keys: &'static [&'static str],
        parent: Arc<RwLock<Component>>,
    ) -> Self {
        Self {
            family,
            label_keys,
            parent,
            instances: Default::default(),
        }
    }

    /// Set the gauge of one subject, given as one value for each of
    /// the family's subject labels.
    fn set(&mut self, subject: &[&str], value: f64) {
        let key: Vec<String> = subject.iter().map(|s| s.to_string()).collect();
        if let Some(g) = self.instances.get(&key) {
            g.set(value);
            return;
        }
        let mut pairs = self.label_keys.iter().zip(subject);
        let Some((first_key, first_value)) = pairs.next() else {
            return;
        };
        let coord = pairs.fold(
            nmbrs_metrics::labels::Labels::of(*first_key, *first_value),
            |labels, (k, v)| labels.with(*k, *v),
        );
        let cell = nmbrs_metrics::cells::resolve_under(&self.parent, &coord);
        let labels = {
            let guard = cell.read().unwrap_or_else(|e| e.into_inner());
            guard.effective_labels().clone()
        };
        let g = Arc::new(ValueGauge::new(labels.with("family", self.family)));
        let registered = cell
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .register_instrument(
                self.family,
                nmbrs_metrics::component::InstrumentRef::Gauge(g.clone()),
            );
        if let Err(e) = registered {
            // One cell, one family: a second registration here is a
            // programming error worth hearing about once, not per sample.
            crate::diag!(
                crate::observer::LogLevel::Warn,
                "sysmon: {family} cell {subject}: {e}",
                family = self.family,
                subject = key.join("/")
            );
        }
        g.set(value);
        self.instances.insert(key, g);
    }
}

/// The gauges of the enabled categories.
pub(super) struct Gauges {
    /// Host-scalar measures — no subject, so they live on the session root
    /// itself and carry exactly its labels.
    host: HashMap<&'static str, Arc<ValueGauge>>,
    /// Subject-dimensioned measures — one cell per device / core / mount /
    /// interface / process.
    subject: HashMap<&'static str, SubjectGauge>,
}

impl Gauges {
    /// Register gauges for the ENABLED categories on the session component.
    /// Direct registration on the session root — no child component, no new
    /// labels: the samples describe the whole host, which is exactly the
    /// session's dimensional cell.
    ///
    /// Subject-dimensioned families register per cell at first sight of
    /// each subject, NOT here — registering on the root as well would claim
    /// the family for the un-refined identity and collide with the first
    /// cell.
    pub fn register(component: &Arc<RwLock<Component>>, cats: Categories) -> Result<Self, String> {
        let mut gauges = Self {
            host: HashMap::new(),
            subject: HashMap::new(),
        };
        let mut guard = component.write().unwrap_or_else(|e| e.into_inner());
        let labels = guard.effective_labels().clone();
        for family in FAMILIES.iter().filter(|f| (f.enabled)(&cats)) {
            match family.subject {
                label_keys if !label_keys.is_empty() => {
                    gauges.subject.insert(
                        family.name,
                        SubjectGauge::new(family.name, label_keys, component.clone()),
                    );
                }
                _ => {
                    let g = Arc::new(ValueGauge::new(labels.with("family", family.name)));
                    guard.register_instrument(
                        family.name,
                        nmbrs_metrics::component::InstrumentRef::Gauge(g.clone()),
                    )?;
                    gauges.host.insert(family.name, g);
                }
            }
        }
        Ok(gauges)
    }

    /// Set a host-wide gauge. A family whose category is off has no
    /// gauge, and nothing is done.
    fn set(&self, family: &str, value: f64) {
        if let Some(g) = self.host.get(family) {
            g.set(value);
        }
    }

    /// Set one subject's gauge, likewise. The subject is one value for
    /// each of the family's subject labels.
    fn set_at(&mut self, family: &str, subject: &[&str], value: f64) {
        if let Some(g) = self.subject.get_mut(family) {
            g.set(subject, value);
        }
    }

    /// Write one sample window to the gauges.
    pub fn publish(&mut self, sample: &SysmonSample) {
        for reading in readings(sample) {
            if reading.subject.is_empty() {
                self.set(reading.family, reading.value);
            } else {
                let subject: Vec<&str> = reading.subject.iter().map(String::as_str).collect();
                self.set_at(reading.family, &subject, reading.value);
            }
        }
    }
}

/// One measure of one sample window: a family, the subject it is of
/// (one value for each of the family's subject labels; empty for the
/// host as a whole), and the value.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub family: &'static str,
    pub subject: Vec<String>,
    pub value: f64,
}

/// The families whose value is a level read at a moment (memory in
/// use, space taken, a process's size). Every other family is a share
/// of the window's time or a rate over it.
const LEVELS: &[&str] = &[
    "sysmon_ram_util",
    "sysmon_ram_util_cached",
    "sysmon_storage_util",
    "sysmon_proc_rss_bytes",
    "sysmon_proc_threads",
    "sysmon_cgroup_mem_bytes",
];

/// True when `family` is a level read at a moment, and not a share of
/// or a rate over the window.
pub fn is_level(family: &str) -> bool {
    LEVELS.contains(&family)
}

/// The labels the subject of `family` is told apart by.
pub fn subject_labels(family: &str) -> &'static [&'static str] {
    FAMILIES
        .iter()
        .find(|f| f.name == family)
        .map(|f| f.subject)
        .unwrap_or(&[])
}

/// Every measure a sample window holds, by family.
pub fn readings(sample: &SysmonSample) -> Vec<Reading> {
    let mut out = Vec::new();
    let mut host = |family: &'static str, value: f64| {
        out.push(Reading {
            family,
            subject: Vec::new(),
            value,
        })
    };
    if let Some(cpu) = &sample.cpu {
        host("sysmon_cpu_util", cpu.mean);
        host("sysmon_cpu_core_p25", cpu.p25);
        host("sysmon_cpu_core_p50", cpu.p50);
        host("sysmon_cpu_core_p75", cpu.p75);
    }
    if let Some((committed, cached)) = sample.ram {
        host("sysmon_ram_util", committed);
        host("sysmon_ram_util_cached", cached);
    }
    if let Some(util) = sample.rambw {
        host("sysmon_rambw_util", util);
    }
    if let Some(p) = &sample.pressure {
        host("sysmon_pressure_cpu", p.cpu);
        host("sysmon_pressure_mem", p.mem);
        host("sysmon_pressure_mem_full", p.mem_full);
        host("sysmon_pressure_io", p.io);
        host("sysmon_pressure_io_full", p.io_full);
    }
    let mut of = |family: &'static str, subject: &[&str], value: f64| {
        out.push(Reading {
            family,
            subject: subject.iter().map(|s| s.to_string()).collect(),
            value,
        })
    };
    if let Some(cpu) = &sample.cpu {
        of(
            "sysmon_cpu_core_max",
            &[&cpu.top_core.to_string()],
            cpu.max_core,
        );
    }
    if let Some((device, util)) = &sample.io {
        of("sysmon_io_util", &[device], *util);
    }
    for rate in &sample.io_rates {
        let device = [rate.device.as_str()];
        of("sysmon_io_read_bytes_per_s", &device, rate.read_bytes_per_s);
        of(
            "sysmon_io_write_bytes_per_s",
            &device,
            rate.write_bytes_per_s,
        );
        of("sysmon_io_read_ops_per_s", &device, rate.read_ops_per_s);
        of("sysmon_io_write_ops_per_s", &device, rate.write_ops_per_s);
    }
    if let Some((mount, util)) = &sample.storage {
        of("sysmon_storage_util", &[mount], *util);
    }
    for rate in &sample.net {
        let iface = [rate.iface.as_str()];
        of("sysmon_net_rx_bytes_per_s", &iface, rate.rx_bytes_per_s);
        of("sysmon_net_tx_bytes_per_s", &iface, rate.tx_bytes_per_s);
    }
    for p in &sample.procs {
        let name = [p.name.as_str()];
        of("sysmon_proc_cpu_cores", &name, p.cpu_cores);
        of("sysmon_proc_rss_bytes", &name, p.rss_bytes);
        of("sysmon_proc_threads", &name, p.threads);
        if let Some((read, write)) = p.io_bytes_per_s {
            of("sysmon_proc_read_bytes_per_s", &name, read);
            of("sysmon_proc_write_bytes_per_s", &name, write);
        }
    }
    for group in &sample.cgroups {
        let name = [group.name.as_str()];
        if let Some(cores) = group.cpu_cores {
            of("sysmon_cgroup_cpu_cores", &name, cores);
        }
        if let Some(bytes) = group.mem_bytes {
            of("sysmon_cgroup_mem_bytes", &name, bytes);
        }
        for io in &group.io {
            let at = [group.name.as_str(), io.device.as_str()];
            of(
                "sysmon_cgroup_io_read_bytes_per_s",
                &at,
                io.read_bytes_per_s,
            );
            of(
                "sysmon_cgroup_io_write_bytes_per_s",
                &at,
                io.write_bytes_per_s,
            );
            of("sysmon_cgroup_io_read_ops_per_s", &at, io.read_ops_per_s);
            of("sysmon_cgroup_io_write_ops_per_s", &at, io.write_ops_per_s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A subject-dimensioned gauge materialises ONE cell per subject under
    /// the session component, each series carrying the subject as a label —
    /// and re-setting an existing subject attaches no twin.
    #[test]
    fn subject_gauges_dimension_by_cell_under_the_session_component() {
        let session = Arc::new(RwLock::new(nmbrs_metrics::component::Component::new(
            nmbrs_metrics::labels::Labels::of("session", "s1"),
            std::collections::HashMap::new(),
        )));
        let mut g = SubjectGauge::new("sysmon_io_util", &["device"], session.clone());
        g.set(&["nvme1n1"], 0.97);
        g.set(&["nvme2n1"], 0.40);
        g.set(&["nvme1n1"], 0.98);

        let guard = session.read().unwrap();
        assert_eq!(
            guard.child_count(),
            2,
            "one cell per device, re-sets attach no twin"
        );
        drop(guard);
        assert_eq!(g.instances.len(), 2);
        // The series carries session + device + family — the session's
        // identity refined by the subject, never replaced.
        let labels = g.instances[&vec!["nvme1n1".to_string()]]
            .labels()
            .to_prometheus();
        for owned in ["session=", "device=\"nvme1n1\"", "family="] {
            assert!(labels.contains(owned), "{owned} missing from {labels}");
        }
    }

    /// Only the enabled categories' families are registered, and a
    /// sample for a category that is off is not written anywhere.
    #[test]
    fn only_enabled_categories_have_gauges() {
        let session = Arc::new(RwLock::new(nmbrs_metrics::component::Component::new(
            nmbrs_metrics::labels::Labels::of("session", "s1"),
            std::collections::HashMap::new(),
        )));
        let cats = Categories {
            ram: true,
            net: true,
            ..Categories::default()
        };
        let mut gauges = Gauges::register(&session, cats).unwrap();
        assert_eq!(gauges.host.len(), 2);
        assert_eq!(gauges.subject.len(), 2);
        gauges.publish(&SysmonSample {
            ram: Some((0.25, 0.5)),
            pressure: Some(Default::default()),
            net: vec![nmbrs_host::net::NetRate {
                iface: "eth0".into(),
                rx_bytes_per_s: 10.0,
                tx_bytes_per_s: 20.0,
            }],
            ..SysmonSample::default()
        });
        assert_eq!(gauges.host["sysmon_ram_util"].get(), 0.25);
        assert_eq!(
            gauges.subject["sysmon_net_tx_bytes_per_s"].instances[&vec!["eth0".to_string()]].get(),
            20.0
        );
    }

    /// A control group's I/O is one series per group and device, each
    /// carrying both labels.
    #[test]
    fn a_groups_io_is_dimensioned_by_group_and_device() {
        let session = Arc::new(RwLock::new(nmbrs_metrics::component::Component::new(
            nmbrs_metrics::labels::Labels::of("session", "s1"),
            std::collections::HashMap::new(),
        )));
        let cats = Categories {
            cgroup: true,
            ..Categories::default()
        };
        let mut gauges = Gauges::register(&session, cats).unwrap();
        gauges.publish(&SysmonSample {
            cgroups: vec![nmbrs_host::cgroup::CgroupReading {
                name: "node".into(),
                cpu_cores: Some(1.5),
                mem_bytes: None,
                io: vec![nmbrs_host::cgroup::CgroupIoRate {
                    device: "md0".into(),
                    read_bytes_per_s: 1.0,
                    write_bytes_per_s: 2.0,
                    read_ops_per_s: 3.0,
                    write_ops_per_s: 4.0,
                }],
            }],
            ..SysmonSample::default()
        });
        let key = vec!["node".to_string(), "md0".to_string()];
        let written = &gauges.subject["sysmon_cgroup_io_write_bytes_per_s"].instances[&key];
        assert_eq!(written.get(), 2.0);
        let labels = written.labels().to_prometheus();
        for owned in ["cgroup=\"node\"", "device=\"md0\""] {
            assert!(labels.contains(owned), "{owned} missing from {labels}");
        }
        // The controller that was off has no series.
        assert!(
            gauges.subject["sysmon_cgroup_mem_bytes"]
                .instances
                .is_empty()
        );
    }

    /// Every level is a family, and a family's subject is known by name.
    #[test]
    fn levels_and_subjects_are_of_the_families() {
        for level in LEVELS {
            assert!(FAMILIES.iter().any(|f| f.name == *level), "{level}");
        }
        assert!(is_level("sysmon_ram_util") && !is_level("sysmon_cpu_util"));
        assert_eq!(subject_labels("sysmon_cpu_util"), &[] as &[&str]);
        assert_eq!(
            subject_labels("sysmon_cgroup_io_write_bytes_per_s"),
            &["cgroup", "device"]
        );
    }

    /// A family name is given once, and each is under `sysmon_`.
    #[test]
    fn family_names_are_unique() {
        let mut names: Vec<&str> = FAMILIES.iter().map(|f| f.name).collect();
        assert!(names.iter().all(|n| n.starts_with("sysmon_")));
        names.sort_unstable();
        let total = names.len();
        names.dedup();
        assert_eq!(names.len(), total);
    }
}
