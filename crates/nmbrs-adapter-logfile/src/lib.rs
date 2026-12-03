// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `logfile` adapter (SRD-117): follow a log, one file or a
//! rotated set of them, and deliver what named rules find as captures,
//! instruments and awaitable events.
//!
//! The pieces, from the bytes up:
//!
//! - [`fileset`]: `file:` as a name pattern whose decimal-digit groups
//!   give the reading order.
//! - [`change`]: where the reader's wait gets its reason to check
//!   again: polling, or the kernel's notification where there is one.
//! - [`timestamp`], [`probe`]: how the log stamps its lines, and
//!   looking into a file without reading it through.
//! - [`pattern`], [`rule`], [`scan`]: rules, and the one literal pass
//!   over each chunk that finds the lines they apply to.
//! - [`opening`], [`reader`], [`accum`], [`tail`]: the reader thread.
//! - [`state`]: what the reader publishes and ops read, without a lock.
//! - [`checkpoint`]: where a tail has read to, kept for the next one.
//! - [`spec`], [`registry`], [`ops`], [`metrics`]: the workload's side.

pub mod accum;
pub mod change;
#[cfg(target_os = "linux")]
mod change_inotify;
#[cfg(target_os = "macos")]
mod change_kqueue;
pub mod checkpoint;
pub mod fileset;
pub mod metrics;
pub mod opening;
pub mod ops;
pub mod pattern;
pub mod probe;
pub mod reader;
pub mod registry;
pub mod rule;
pub mod scan;
pub mod spec;
pub mod state;
pub mod tail;
pub mod timestamp;
pub mod units;

use std::sync::Arc;

use nmbrs_runtime::adapter::{DisplayPreference, DriverAdapter, PreMapContext};
use nmbrs_workload::model::ParsedOp;

use registry::{ADAPTER, TailRegistry};

/// The session's tail registry: the running session's when there is
/// one, else a registry of its own for an adapter built outside one.
fn session_registry() -> Arc<TailRegistry> {
    match nmbrs_runtime::resource_pool::active_pool() {
        Some(pool) => pool.extension(TailRegistry::default),
        None => Arc::new(TailRegistry::default()),
    }
}

inventory::submit! {
    nmbrs_runtime::adapter::AdapterRegistration {
        name: ADAPTER,
        known_params: || &[],
        // The adapter writes nothing to the console.
        display_preference: |_| DisplayPreference::Auto,
        supported_controls: || &[],
        create: |params| Box::pin(async move {
            Ok(Arc::new(ops::LogfileAdapter::new(session_registry(), params))
                as Arc<dyn DriverAdapter>)
        }),
    }
}

/// Show the registry an op before the run (SRD-117 §9.1).
fn pre_map_op(ctx: &PreMapContext<'_>, _phase: &str, op: &ParsedOp) -> Result<(), String> {
    let registry = ctx.pool.extension(TailRegistry::default);
    match ops::read_for_pre_map(op, ctx.params)? {
        Some(spec) => registry.declare(&op.name, &spec),
        None => {
            registry.defer();
            Ok(())
        }
    }
}

/// Start every tail the walk gathered (SRD-117 §3.9).
fn pre_map_finish(ctx: &PreMapContext<'_>) -> Result<(), String> {
    let registry = ctx.pool.extension(TailRegistry::default);
    // Positions are kept beside the sessions, so the next session can
    // go on from this one's.
    let state_dir = ctx
        .session_dir
        .and_then(|dir| dir.parent())
        .map(|root| root.join(".logfile"));
    registry.configure(state_dir, ctx.positions.clone(), ctx.dry_run);
    registry.start_declared()
}

inventory::submit! {
    nmbrs_runtime::adapter::PreMapHook {
        adapter: ADAPTER,
        op: pre_map_op,
        finish: pre_map_finish,
    }
}

// Every family is under `logfile_`: the fixed ones of SRD-117 §6, and
// `logfile_<rule>_<field>` for each rule's `record:`.
inventory::submit! {
    nmbrs_runtime::adapter::AdapterMetricFamilies {
        adapter: ADAPTER,
        families: &[],
        prefix: Some("logfile_"),
    }
}
