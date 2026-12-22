// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! # nmbrs-runtime
//!
//! Workload execution runtime for nmbrs. Owns the async dispatch
//! loop, the adapter trait that workload backends implement, op
//! sequencing across stanzas, error-handler integration, observer
//! callbacks, and the runner that ties everything together.
//!
//! This is the integration crate — it depends on every other
//! `nb-*` library and is depended on by `nmbrs` (and by every
//! persona binary). External consumers shouldn't usually need to
//! reach into it directly; the public-facing path is `nmbrs run`
//! or [`runner::run`].
//!
//! ## Pieces
//!
//! - [`adapter::DriverAdapter`] — the trait every workload
//!   backend implements. CQL, HTTP, stdout, testkit, plotter, and
//!   user-supplied adapters all register via the inventory
//!   pattern in `adapters`.
//! - [`activity::Activity`] — one running concurrency unit. Owns
//!   the cycle source, the op sequencer, the fiber pool, the
//!   error router, and the metrics scope. Multiple activities
//!   can run concurrently within one phase.
//! - [`runner::run`] / [`runner::run_with_observer`] — orchestrate
//!   the whole session: parse
//!   workload, build component tree, route metrics, walk the
//!   scenario tree, supervise activities.
//! - [`scope_tree`] / [`scene_tree`] — the canonical scenario-
//!   tree shape and the runtime presentation surface (SRD 18b).
//! - `scheduler` — `schedule=` CLI param parses to a
//!   `scheduler::ScheduleSpec`; the `scheduler::TreeScheduler`
//!   walks the tree and forks concurrent siblings via
//!   `tokio::JoinSet` + `Semaphore` based on per-level limits.
//! - [`observer::RunObserver`] — lifecycle callbacks (phase
//!   start / progress / complete / fail). The TUI is one
//!   implementor; stderr is the default.
//! - [`bindings`] / [`scope`] — workload bindings → Polydat Kernel
//!   compilation, with cache-and-rebind across phase iterations.
//!
//! ## Out of scope
//!
//! - Polydat DSL parsing and compilation: see [`polydat`].
//! - Workload YAML parsing: see [`nmbrs_workload`].
//! - Component tree, instruments, cadence reporter: see
//!   [`nmbrs_metrics`].
//! - Rate limiting: see [`nmbrs_rate`].
//! - Error handler primitives: see [`nmbrs_errorhandler`].
//!
//! ## See also
//!
//! - SRD 29 (`docs/SRD/29_execution_engine.md`) — the engine
//!   front door: this crate's public contract surface, the
//!   load-bearing axioms, and the SRD ↔ module map.
//! - SRD 01 (`docs/SRD/01_system_overview.md`) — overall
//!   architecture.
//! - SRD 18b — scenario-tree, scope-tree, scheduler.
//! - SRD 22 (`docs/SRD/22_op_sequencing.md`) — op sequencing
//!   and stanza model.
//! - SRD 30 (`docs/SRD/30_adapter_interface.md`) — adapter
//!   trait surface.

// Polydat node registrations that need nmbrs-runtime's runtime
// services (component tree + controls + fiber context). Moved out
// of polydat itself so polydat can publish standalone — see
// `polydat_nodes/mod.rs` for the rationale.
pub mod activity;
pub mod adapter;
pub(crate) mod adapters;
/// SRD-115 §4.8 — the admission check: every row a predicated search
/// returns must be a row its predicate admits.
pub(crate) mod admission;
pub mod bindings;
pub mod bound_op;
pub mod check_floor;
pub mod checkpoint;
/// SRD-92 / ExecUnification Step 5a — the unified child-stream contract
/// (`ChildSource` + `Realizability`). Additive; callers land in 5b+.
pub(crate) mod child_source;
mod comprehension_checks;
pub mod concurrent;
pub mod control_catalog;
mod cursor_ordinals;
pub mod cursor_sources;
pub(crate) mod daemon_pool;
/// Boolean `NMBRS_DEBUG_*` developer switches.
pub mod debug_env;
pub(crate) mod describe;
pub(crate) mod error_policy;
pub mod exec_events;
pub mod execution_context;
pub(crate) mod executor;
pub mod fiber_engine;
pub(crate) mod fiber_pool;
pub mod fixture;
mod inferred_inputs;
/// Lifecycle event vocabulary: the kind-tag [`lifecycle::EventType`]
/// and its [`lifecycle::SubjectKind`], shared by the readout
/// binder and the checkpoint log.
pub mod lifecycle;
pub mod log_sink;
pub mod observer;
pub mod op_cells;
pub mod op_modifier;
pub mod opseq;
/// SRD-86 — the optimizer service boundary: the `Optimizer`/`Objective`
/// contract + registry the phase-execution driver uses, defined here in the
/// core with no dependency on any algorithm crate. Public so algorithm crates
/// (e.g. `nmbrs-optimizers`) can register against it and the CLI can discover.
pub mod optimize;
pub mod output_channel;
pub(crate) mod params;
/// Phase-end trigger registry — content-agnostic callbacks
/// that fire after every phase completion or failure. Used by
/// the `watch=plots` / `watch=report` CLI flags to keep an
/// external view (plot image, report html) up-to-date as the
/// run progresses.
pub mod phase_end_triggers;
/// The error spec a phase runs under (SRD-03 §"A phase's `errors:`").
pub mod phase_errors;
pub(crate) mod phase_filter;
/// SRD-76 phase outcome disposition (structured
/// per-phase status + error list).
pub mod phase_outcome;
/// SRD-71 P3 phase-scoped CLI parameter overrides
/// (`<phase-pattern>.<param>=<value>`).
pub(crate) mod phase_params;
pub mod phase_watch;
pub mod polydat_audit;
pub mod polydat_nodes;
pub(crate) mod profiler;
pub(crate) mod readout_context;
pub mod readouts;
/// SRD-77 refine plan — pre-computed skip set + next-execution
/// id, derived from a session's prior `phase_outcomes` rows.
/// The runner builds one when `nmbrs refine` re-attaches to an
/// existing session; the executor's phase-walk gate checks it
/// before dispatching each phase's per-cycle work.
pub mod refine_plan;
pub(crate) mod relevancy;
pub mod resource_pool;
pub mod runner;
pub mod scene_tree;
pub(crate) mod scheduler;
pub mod scope;
pub(crate) mod scope_elision;
pub mod scope_kernel;
pub mod scope_synth;
pub mod scope_tree;
pub mod secret_params;
pub mod session;
pub mod session_signals;
pub(crate) mod stop_conditions;
pub mod store_cadence;
pub mod suggest;
pub mod synthesis;
pub mod sysmon;
pub mod sysmon_params;
pub mod throttle;
pub mod timeval;
pub(crate) mod trace_router;
pub mod validation;
pub(crate) mod verify_checks;
pub mod wires;
pub mod workload_lint;
pub(crate) mod workload_shell;
pub(crate) mod wrapper_registrations;
pub mod wrapper_registry;
pub mod wrapper_resolver;
pub mod wrappers;
/// SRD-100 P2 — the per-phase status builder, re-exported for the display
/// consumer (nmbrs-tui) that now folds `active_phases` and renders each
/// phase's status line itself (the module otherwise stays crate-private).
pub use readout_context::{build_inline_refresh_context, is_internal_counter};
pub mod report_anchor;

/// The interpreter kernel of `source` under default compile options:
/// the kernel a unit test builds a scope or drives wires over.
#[cfg(test)]
pub(crate) fn interpreter_kernel(
    source: &str,
) -> Result<polydat::kernel::PolydatKernel, polydat::KernelError> {
    polydat::dsl::compile_interpreter(source, &polydat::dsl::CompileOptions::default())
}

/// A scratch-name suffix unique across parallel tests and processes:
/// parallel tests can read the same clock tick, so the pid and a
/// per-process sequence keep their directories apart.
#[cfg(test)]
pub(crate) fn scratch_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{n:x}-{seq}", std::process::id())
}
