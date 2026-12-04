// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `host` adapter (SRD-118 §6): measure the host on demand, from
//! an op.
//!
//! The session sampler (`sysmon=`) watches the host continuously. This
//! adapter is for a measurement taken at a chosen point in a scenario.
//! There are two:
//!
//! - `dir:`, the disk space a directory takes, which costs too much to
//!   repeat every few seconds. A one-cycle phase before a load and
//!   another after it give the space the load added.
//! - `read:`, the counters the sampler takes its rates from. Read
//!   before a phase and after it, their difference is that phase's
//!   exact total.
//!
//! The host itself is read by `nmbrs-host`. Here:
//!
//! - [`spec`]: the op's fields.
//! - [`ops`]: the adapter, the op and its gauges.
//! - [`reading`]: a `read:` op's reading as a result and as gauges.

pub mod ops;
pub mod reading;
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
