// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `host` adapter (SRD-118 §6): measure the host on demand, from
//! an op.
//!
//! The session sampler (`sysmon=`) watches the host continuously. This
//! adapter is for a measurement taken at a chosen point in a scenario
//! and too costly to repeat every few seconds, the first being the
//! disk space a directory takes: a one-cycle phase before a load and
//! another after it give the space the load added.
//!
//! - [`du`]: the walk, counted as `du` counts.
//! - [`spec`]: the op's fields.
//! - [`ops`]: the adapter, the op and its gauges.

pub mod du;
pub mod ops;
pub mod spec;

use std::sync::Arc;

use nmbrs_runtime::adapter::{DisplayPreference, DriverAdapter};

inventory::submit! {
    nmbrs_runtime::adapter::AdapterRegistration {
        name: ops::ADAPTER,
        known_params: || &[],
        // The adapter writes nothing to the console.
        display_preference: |_| DisplayPreference::Auto,
        supported_controls: || &[],
        create: |params| Box::pin(async move {
            Ok(Arc::new(ops::HostAdapter::new(params)) as Arc<dyn DriverAdapter>)
        }),
    }
}

// Every family the op publishes is under `host_`.
inventory::submit! {
    nmbrs_runtime::adapter::AdapterMetricFamilies {
        adapter: ops::ADAPTER,
        families: &[],
        prefix: Some("host_"),
    }
}
