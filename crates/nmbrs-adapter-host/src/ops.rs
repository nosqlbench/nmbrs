// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The adapter and its op (SRD-118 §6).
//!
//! A `dir:` op walks its directory each time it runs and returns
//! what it holds. The walk reads the filesystem, so it runs on a
//! blocking thread and the op's fiber waits for it without holding a
//! worker.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::snapshot::{GaugeValue, MetricValue};
use nmbrs_runtime::adapter::{
    AdapterError, DriverAdapter, ExecutionError, JsonBody, Kernel, KernelLookup, Lookup,
    OpDispenser, OpResult,
};
use nmbrs_workload::model::ParsedOp;
use serde_json::json;

use crate::du::{self, Usage};
use crate::spec::{KNOWN_FIELDS, Missing, OpSpec, Unreadable, read_op};

/// The adapter's name in a workload.
pub const ADAPTER: &str = "host";

/// The host adapter.
pub struct HostAdapter {
    /// The session's params, for a name the phase kernel does not carry.
    params: HashMap<String, String>,
}

impl HostAdapter {
    pub fn new(params: HashMap<String, String>) -> Self {
        Self { params }
    }
}

impl DriverAdapter for HostAdapter {
    fn name(&self) -> &str {
        ADAPTER
    }

    fn map_op<'a>(
        &'a self,
        template: &'a ParsedOp,
        parent: Arc<dyn Kernel>,
    ) -> nmbrs_runtime::adapter::MapOpFuture<'a> {
        Box::pin(async move {
            let lookup = |name: &str| {
                KernelLookup::new(&*parent)
                    .lookup(name)
                    .map(|value| value.to_display_string())
                    .or_else(|| self.params.get(name).cloned())
            };
            let spec = read_op(&template.name, &template.op, &lookup)
                .map_err(|e| format!("op '{}': {e}", template.name))?;
            Ok(Box::new(HostDispenser {
                op: template.name.clone(),
                spec,
                latest: Mutex::new(None),
                kernel: parent,
            }) as Box<dyn OpDispenser>)
        })
    }

    fn known_op_fields(&self) -> Option<&'static [&'static str]> {
        Some(KNOWN_FIELDS)
    }
}

/// One measurement, as the op returns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    pub usage: Usage,
    /// `(total, available)` bytes of the filesystem the directory is
    /// on, when it could be asked.
    pub filesystem: Option<(u64, u64)>,
    pub elapsed_ns: u64,
}

/// Measure the directory an op names, as the op is told to.
pub fn measure(spec: &OpSpec) -> Result<Measured, String> {
    let started = Instant::now();
    let skip = spec.unreadable == Unreadable::Skip;
    let usage = match du::measure(&spec.dir, skip) {
        Ok(usage) => usage,
        Err(unreadable)
            if spec.missing == Missing::Zero
                && unreadable.path == spec.dir
                && unreadable.error.kind() == std::io::ErrorKind::NotFound =>
        {
            Usage::default()
        }
        Err(unreadable) => {
            return Err(format!(
                "{}: {}",
                unreadable.path.display(),
                unreadable.error
            ));
        }
    };
    Ok(Measured {
        usage,
        filesystem: du::filesystem(&spec.dir),
        elapsed_ns: started.elapsed().as_nanos() as u64,
    })
}

/// One host op.
pub struct HostDispenser {
    op: String,
    spec: OpSpec,
    /// The op's last measurement, which its gauges report.
    latest: Mutex<Option<Measured>>,
    /// The op-template kernel the op was mapped against.
    kernel: Arc<dyn Kernel>,
}

fn op_error(name: &str, message: String) -> ExecutionError {
    ExecutionError::Op(AdapterError {
        error_name: name.to_string(),
        message,
        retryable: false,
    })
}

impl OpDispenser for HostDispenser {
    fn canonical_kernel(&self) -> Option<&Arc<dyn Kernel>> {
        Some(&self.kernel)
    }

    fn execute<'a>(
        &'a self,
        _cycle: u64,
        _ctx: &'a nmbrs_runtime::adapter::ExecCtx<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<OpResult, ExecutionError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let spec = self.spec.clone();
            let measured = tokio::task::spawn_blocking(move || measure(&spec))
                .await
                .map_err(|e| op_error("host_measure_failed", format!("op '{}': {e}", self.op)))?
                .map_err(|e| {
                    op_error(
                        "host_dir_unreadable",
                        format!("op '{}': cannot measure {e}", self.op),
                    )
                })?;
            *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(measured);
            let usage = measured.usage;
            let mut body = json!({
                "path": self.spec.dir.display().to_string(),
                "bytes": usage.bytes,
                "apparent_bytes": usage.apparent_bytes,
                "files": usage.files,
                "dirs": usage.dirs,
                "unreadable": usage.unreadable,
                "elapsed_ns": measured.elapsed_ns,
            });
            if let Some((total, available)) = measured.filesystem {
                body["fs_total_bytes"] = total.into();
                body["fs_available_bytes"] = available.into();
            }
            Ok(OpResult {
                body: Some(Box::new(JsonBody(body))),
                skipped: false,
            })
        })
    }

    /// The last measurement as gauges, labelled with the measurement's
    /// label. Nothing before the op has run.
    fn adapter_metrics(&self) -> Vec<(String, Labels, MetricValue)> {
        let Some(measured) = *self.latest.lock().unwrap_or_else(|e| e.into_inner()) else {
            return Vec::new();
        };
        let labels = Labels::of("dir", self.spec.label.as_str());
        let usage = measured.usage;
        let mut gauges = vec![
            ("host_dir_bytes", usage.bytes),
            ("host_dir_apparent_bytes", usage.apparent_bytes),
            ("host_dir_files", usage.files),
            ("host_dir_unreadable", usage.unreadable),
        ];
        if let Some((total, available)) = measured.filesystem {
            gauges.push(("host_dir_fs_total_bytes", total));
            gauges.push(("host_dir_fs_available_bytes", available));
        }
        gauges
            .into_iter()
            .map(|(family, value)| {
                (
                    family.to_string(),
                    labels.clone(),
                    MetricValue::Gauge(GaugeValue::new(value as f64)),
                )
            })
            .collect()
    }

    fn describe(&self) -> Option<String> {
        Some(format!(
            "measure the directory {} as '{}'",
            self.spec.dir.display(),
            self.spec.label
        ))
    }
}
