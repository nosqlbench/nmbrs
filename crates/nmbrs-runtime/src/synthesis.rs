// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Per-fiber Polydat Kernel construction.
//!
//! `OpBuilder` owns the activity's source kernel and seeds each
//! per-fiber [`FiberBuilder`] with a kernel bound under it, on the
//! fiber engine where it has an image ([`crate::fiber_engine`]), plus
//! the named scope overrides. The
//! adapter-facing cycle-time bind-point resolution path
//! historically lived here too, but SRD-68 Push 5 retired it in
//! favour of the generic [`crate::wires::WireSource`] surface;
//! this module now scopes to fiber construction and bind-point
//! validation.
//!
//! See `docs/SRD/68_dispenser_owned_polydat_context.md` for the
//! resolution model.

use std::sync::{Arc, OnceLock};

use crate::bound_op::{BoundOp, FiberSource, OpBinding, OpScope};
use crate::fiber_engine::OpTemplateModule;
use crate::scope_kernel::ScopeKernel;
use nmbrs_workload::bindpoints::{self, BindPoint, BindQualifier};
use nmbrs_workload::model::ParsedOp;
use polydat::Kernel;
use polydat::ast::Value;
use polydat::kernel::{KernelProgram, PolydatProgram};

/// Cached `NMBRS_DIRTY_DEBUG=true` switch — per-cycle `std::env::var`
/// reads measured at ~30% of single-fiber CPU; the OnceLock
/// makes the gate a single atomic load on the hot path. See
/// the matching helper in `wires.rs`.
fn nmbrs_dirty_debug_enabled() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| crate::debug_env::debug_flag("NMBRS_DIRTY_DEBUG"))
}

/// Shared op builder that distributes per-fiber builders.
///
/// Holds the activity's source kernel (immutable, shared). Each
/// executor fiber calls `create_fiber_builder()` to get its own
/// `FiberBuilder` with private kernels — no locks, no contention on
/// the hot path.
pub struct OpBuilder {
    /// Name-keyed scope values (per SRD-13c), written into every new
    /// fiber's kernels. Stored by name rather than `(input_idx, value)`
    /// because each kernel — the fiber main kernel, every per-op-template
    /// kernel — owns its own input layout, and an index captured against
    /// the source kernel doesn't translate. The previous
    /// `Vec<(usize, Value)>` shape silently mis-routed writes across
    /// kernels (e.g. `table` value landing in the `profile` slot of an
    /// op-template kernel whose extern declaration order differed from
    /// the phase scope).
    scope_values: Vec<(String, Value)>,
    /// The source kernel — the activity's own kernel that each
    /// per-fiber `FiberBuilder` binds its main kernel under. Owning the
    /// kernel (not just its program) carries the activity's full cell
    /// state — own input-slot cells plus transit cells inherited from
    /// ancestors — to every fiber's main kernel.
    source_kernel: Arc<ScopeKernel>,
    /// SRD-13d Phase 9 — per-op-template kernel programs keyed
    /// by op name. Populated by [`Self::with_op_template_programs`]
    /// when the runner has materialised op-template kernels in
    /// the scope tree. An op named here is bound against its own
    /// program ([`Self::bind_op`]); any other op reads the phase's.
    op_template_programs: std::collections::HashMap<String, Arc<PolydatProgram>>,
    /// What a fiber's kernel is bound from for each op-template program
    /// of this phase, by the program's identity: the op-template module
    /// when the phase has one for it, the interpreter program otherwise.
    /// Read by [`Self::bind_op`] and nowhere else.
    sources: std::collections::HashMap<polydat::kernel::ProgramId, FiberSource>,
}

/// The identity an interpreter program's kernels report.
fn program_id_of(program: &Arc<PolydatProgram>) -> polydat::kernel::ProgramId {
    KernelProgram::program_id(program.as_ref())
}

impl OpBuilder {
    /// Create an OpBuilder from a kernel.
    ///
    /// If the kernel has scope values (set via `materialize_wiring_from_outer`
    /// or directly via `kernel.state().set_input`), they are
    /// captured and propagated into every fiber's kernels.
    pub fn new(kernel: impl crate::scope_kernel::IntoSharedScope) -> Self {
        let kernel: Arc<ScopeKernel> = kernel.into_shared_scope();
        // Scope values seed PLAIN slots only. A CELL-BOUND slot's value
        // is the live shared cell — snapshotting it here freezes the
        // cell's activity-start value, and every downstream
        // re-application (fiber seeding, the stanza-boundary
        // `reset_captures`) would `set_input` that stale snapshot
        // THROUGH the cell, clobbering later writes for every kernel
        // sharing it. Same exclusion `reset_inputs` documents:
        // cells are cross-kernel shared state with their own
        // lifecycle.
        let scope_values: Vec<(String, Value)> = kernel
            .scope_values()
            .into_iter()
            .filter(|(name, _)| kernel.kernel().input_is_cell_bound(name) != Some(true))
            .collect();
        Self {
            scope_values,
            source_kernel: kernel,
            op_template_programs: std::collections::HashMap::new(),
            sources: std::collections::HashMap::new(),
        }
    }

    /// Install per-op-template kernel programs (SRD-13d Phase 9).
    /// The runner builds these from the scope tree's
    /// `cached_kernel` slots for materialised op-template scopes
    /// and threads them here so wrappers can look up the right
    /// program when constructing their fixtures.
    pub fn with_op_template_programs(
        mut self,
        programs: std::collections::HashMap<String, Arc<PolydatProgram>>,
    ) -> Self {
        for program in programs.values() {
            self.sources
                .entry(program_id_of(program))
                .or_insert_with(|| FiberSource::interpreted(program.clone()));
        }
        self.op_template_programs = programs;
        self
    }

    /// Instantiate per-op kernels from `modules`, the op-template scope
    /// modules of this phase. A module whose fiber-engine image
    /// disagrees with its program is left out, and its per-op kernels
    /// stay on the interpreter.
    pub fn with_op_template_modules(
        mut self,
        modules: impl IntoIterator<Item = (String, Arc<OpTemplateModule>)>,
    ) -> Self {
        for (name, module) in modules {
            let Some(image) =
                crate::fiber_engine::module_image(&module, &format!("op template '{name}'"))
            else {
                continue;
            };
            // The module stands in for its interpreter program, whose
            // identity an op's program is found by.
            self.sources.insert(
                program_id_of(module.program()),
                FiberSource {
                    program: module.program().clone(),
                    image,
                    module: Some(module.clone()),
                },
            );
        }
        self
    }

    /// The program op `name` is bound against: its own op-template
    /// program when the phase has one for it, the phase's program
    /// otherwise. [`Self::bind_op`] binds this program; this accessor is
    /// for the pre-flight validation of bind points, which runs before
    /// any op is bound and makes no kernel (SRD-68 I-6).
    pub fn program_for_op(&self, name: &str) -> Arc<PolydatProgram> {
        self.op_template_programs
            .get(name)
            .cloned()
            .unwrap_or_else(|| self.source_kernel.program().clone())
    }

    /// The activity-wide kernel program. Used by callers that
    /// need the source program shape (output names, manifest)
    /// without rebuilding a fresh kernel.
    pub fn program(&self) -> Arc<PolydatProgram> {
        self.source_kernel.program().clone()
    }

    /// The activity-wide source kernel: the Polydat context every op of
    /// the phase is bound under.
    pub fn source_kernel(&self) -> &Arc<ScopeKernel> {
        &self.source_kernel
    }

    /// Bind op `op_name`: make the kernel its adapter maps it against,
    /// with the program that resolves its names and what each fiber's
    /// kernel for it is bound from (SRD-121). Called once per op, before
    /// the adapter's `map_op`; the returned binding stays with the op
    /// for the activity's life.
    ///
    /// An op with a registered op-template program (phase `bindings:`,
    /// op-level `bindings:`, a `result:` block; the matter the synthesis
    /// pipeline assembled before the activity runs) is bound against
    /// that program under the source kernel: instantiated from its
    /// module on the fiber engine when it has one, on the interpreter
    /// otherwise. Its scope is [`OpScope::Own`].
    ///
    /// An op with none adds nothing of its own. It is bound against a
    /// fork of the source kernel (its program, state and cells) and its
    /// scope is [`OpScope::Phase`].
    ///
    /// # Panics
    /// When the op's kernel cannot be instantiated or bound under the
    /// source kernel, which is a defect in the op-template program the
    /// pipeline produced.
    /// The program each of `op_names` is bound against, as
    /// [`Self::bind_op`] binds it: the op's own op-template program, or
    /// the phase's. Its outputs are the fields the op reads.
    pub fn bound_programs<'a>(
        &self,
        op_names: impl IntoIterator<Item = &'a str>,
    ) -> Vec<Arc<PolydatProgram>> {
        op_names
            .into_iter()
            .map(|name| {
                self.op_template_programs
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| self.source_kernel.program().clone())
            })
            .collect()
    }

    pub fn bind_op(&self, op_name: &str) -> OpBinding {
        let Some(program) = self.op_template_programs.get(op_name) else {
            return OpBinding::new(
                Arc::from(self.source_kernel.fork().into_kernel()),
                FiberSource {
                    program: self.source_kernel.program().clone(),
                    image: self.source_kernel.image().clone(),
                    module: None,
                },
                OpScope::Phase,
            );
        };
        let source = self
            .sources
            .get(&program_id_of(program))
            .cloned()
            .unwrap_or_else(|| FiberSource::interpreted(program.clone()));
        let kernel: Arc<dyn Kernel> = match &source.module {
            Some(module) => Arc::from(
                module
                    .instantiate_under(
                        self.source_kernel.kernel(),
                        crate::fiber_engine::fiber_engine(),
                        &[],
                    )
                    .unwrap_or_else(|e| {
                        panic!("op '{op_name}': canonical kernel failed to instantiate: {e}")
                    }),
            ),
            None => Arc::from(
                polydat::kernel::bind_under(
                    self.source_kernel.kernel(),
                    program.clone() as Arc<dyn KernelProgram>,
                    &[],
                )
                .unwrap_or_else(|e| panic!("op '{op_name}': canonical kernel failed to bind: {e}")),
            ),
        };
        OpBinding::new(kernel, source, OpScope::Own)
    }

    /// Create a per-fiber builder. No locks, no sharing — the fiber
    /// owns its kernels exclusively. Scope values (per-iteration
    /// inputs from `for_each` / `for_combinations` / outer scope
    /// constants) are written into the main kernel's inputs and
    /// remembered on the builder so `reset_captures` (called at
    /// stanza boundaries) can re-apply them — otherwise the
    /// blanket "reset all non-coord inputs" pass would clobber
    /// the iteration's bound values.
    /// Bind a fiber's main kernel once, as [`Self::create_fiber_builder`]
    /// will for every fiber, and report what that bind refuses: a scope
    /// value its slot cannot take, a value polydat refuses while
    /// binding. The executor calls this before a phase starts, so a
    /// phase whose fibers cannot be made fails as a configuration error
    /// and no fiber panics on it (SRD-128 §6).
    pub fn check_fiber_bind(&self) -> Result<(), String> {
        let parent = &self.source_kernel;
        let bindings = try_scope_bindings(parent.program(), &self.scope_values)?;
        polydat::kernel::bind_under(parent.kernel(), parent.image().clone(), &bindings)
            .map(|_| ())
            .map_err(|e| format!("a fiber's main kernel failed to bind: {e}"))
    }

    pub fn create_fiber_builder(&self) -> FiberBuilder {
        // The fiber's main kernel is bound under the activity's source
        // kernel: cells, transit cells, and value-copy bindings flow in
        // automatically, and the scope-init constants materialize, so
        // the fiber observes the same cell handles as the workload-root
        // through the chain.
        //
        // Scope values are bound with it, as iteration bindings, so the
        // main kernel's consts initialize from them (a const is fixed at
        // init). The indices cached here feed the per-cycle
        // `reset_captures` re-application.
        // The fiber's kernels for the activity's ops are bound by
        // `FiberBuilder::attach`, which runs right after this function
        // returns, each from its op's binding.
        FiberBuilder::with_scope(&self.source_kernel, None, self.scope_values.clone())
    }
}

/// Whether a kernel of `program` takes the scope value `name`: it has
/// an input of that name and the input is not a coordinate. A coordinate
/// (a scope's input, which it carries among its values) advances with every
/// cycle through `put_coordinates` and is never written by name; the
/// stanza reset leaves it untouched, so there is nothing to re-apply.
fn takes_scope_value(program: &PolydatProgram, name: &str) -> bool {
    program
        .find_input(name)
        .is_some_and(|idx| program.input_kind(idx) != Some(polydat::kernel::InputKind::Coordinate))
}

/// The scope values a kernel of `program` takes, as the `iter_bindings`
/// its binder writes before the kernel's consts are initialized: each
/// value converted to its slot's declared type, skipping the values
/// `program` has no (non-coordinate) input for. A value its slot's type
/// cannot take, converted or not, is an error.
fn try_scope_bindings(
    program: &PolydatProgram,
    scope_values: &[(String, Value)],
) -> Result<Vec<(String, Value)>, String> {
    scope_values
        .iter()
        .filter(|(name, _)| takes_scope_value(program, name))
        .map(|(name, value)| {
            let value = match program.input_port_type(name) {
                Some(port) => polydat::convert::to_port(value.clone(), port).map_err(|e| {
                    format!("scope value '{name}' failed typed write at scope-init: {e}")
                })?,
                None => value.clone(),
            };
            Ok((name.clone(), value))
        })
        .collect()
}

/// [`try_scope_bindings`] for a fiber, whose phase was checked by
/// [`OpBuilder::check_fiber_bind`] before it started.
///
/// # Panics
/// On a scope value its slot's type cannot take, which that check
/// refuses first: a bug.
fn scope_bindings(
    program: &PolydatProgram,
    scope_values: &[(String, Value)],
) -> Vec<(String, Value)> {
    try_scope_bindings(program, scope_values).unwrap_or_else(|e| panic!("{e}"))
}

/// Per-fiber op builder. Owns its own kernels.
/// No locks, no synchronization, no contention.
///
/// Created via `OpBuilder::create_fiber_builder()` at fiber startup.
///
/// Every kernel here may be on any engine: the main kernel and the
/// per-op kernels run on the fiber engine where an image is available
/// ([`crate::fiber_engine`]) and on the interpreter otherwise. Each is
/// paired with the interpreter program it runs or was imaged from,
/// which shares its input and output indices: names resolve on the
/// program once, and the kernel is driven by index.
pub struct FiberBuilder {
    /// The fiber's main kernel — typically the activity-wide
    /// (workload / phase) program.
    main_kernel: Box<dyn Kernel>,
    /// The phase's cursors, driving first ([`Self::bind_cursors`]).
    cursor_names: Vec<String>,
    /// [`Self::main_kernel`]'s ordinal inputs for them.
    main_cursors: crate::cursor_ordinals::KernelCursors,
    /// The other cursors' ordinals for the op run being dispatched
    /// ([`Self::set_cursor_rows`]).
    cursor_rows: crate::cursor_ordinals::CursorRows,
    /// The interpreter program [`Self::main_kernel`] runs or was
    /// imaged from.
    main_program: Arc<PolydatProgram>,
    /// Scope-bound input values (per-iteration extern bindings)
    /// that should persist across stanza-level `reset_inputs`
    /// resets. Empty for a builder created via plain
    /// [`FiberBuilder::new`]; populated by
    /// [`OpBuilder::create_fiber_builder`].
    scope_values: Vec<(String, Value)>,
    /// SRD-68 invariant I-4: this fiber's kernel for each op of the
    /// activity, in the activity's op order. Bound by [`Self::attach`]
    /// right after fiber spawn, before any cycle runs. Every op has one
    /// (SRD-121 B3).
    per_op: Vec<FiberOp>,
    /// For each entry in [`Self::scope_values`], whether
    /// [`Self::main_kernel`] takes it ([`takes_scope_value`]): a value
    /// the main program does not declare, or declares as a coordinate,
    /// is not re-applied at the stanza reset.
    scope_value_main_taken: Vec<bool>,
    /// Whether some op is bound against a program of its own, and so
    /// reads the main kernel's outputs through its broadcast cells (see
    /// [`Self::set_source_item`]).
    needs_broadcast: bool,
}

/// One fiber's kernel for one op, with what was resolved against its
/// program when it was bound.
struct FiberOp {
    /// The kernel, bound under the fiber's main kernel, on any engine.
    kernel: Box<dyn Kernel>,
    /// The kernel's ordinal inputs for the phase's cursors.
    cursors: crate::cursor_ordinals::KernelCursors,
    /// The interpreter program the kernel runs or was imaged from,
    /// which lists its inputs and outputs.
    program: Arc<PolydatProgram>,
    /// The outputs whose cone contains a `Purity::SideChannel` node:
    /// the only ones the per-cycle "fire side effects" pass pulls, so a
    /// volatile metric reader is not re-evaluated every cycle to fire
    /// an effect it does not have.
    side_effecting: Vec<String>,
    /// For each of the fiber's scope values, parallel to
    /// [`FiberBuilder::scope_values`], whether this program takes it
    /// ([`takes_scope_value`]).
    scope_value_taken: Vec<bool>,
}

/// Validate that all bind points in op templates can be resolved.
///
/// Called at init time. Warns for each unresolvable `{name}` reference.
/// A bind point is resolvable if it matches a Polydat output, input name,
/// or a known capture declaration from another op. Workload params are
/// injected into the Polydat source as constant bindings before compilation,
/// so they resolve as Polydat outputs.
/// Validate that all bind points in op templates can be resolved.
///
/// Returns `Err` with a descriptive message if any bind point is
/// unresolvable. Callers should treat this as a fatal error —
/// unresolved bind points produce broken ops at runtime.
pub fn validate_bind_points(
    templates: &[ParsedOp],
    program_for_op: &dyn Fn(&str) -> Arc<PolydatProgram>,
) -> Result<(), String> {
    // Collect all capture declarations across templates. Captures
    // are extracted at workload-parse time and live on
    // `ParsedOp.captures`; the op-text fields have brackets
    // stripped by then, so re-parsing the text wouldn't surface
    // them.
    let mut capture_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for template in templates {
        for cap in &template.captures {
            capture_names.insert(cap.as_name.clone());
        }
    }

    let mut errors: Vec<String> = Vec::new();

    for template in templates {
        // THIS op's program, not the activity-wide one. An op that owns a
        // kernel (its own `bindings:`, or an adapter that materialises one)
        // has its bindings in that program and nowhere else, so validating
        // every template against the activity kernel reported an op's own
        // binding as unresolvable — `{x}` in `stmt:`/`raw:` failed at RUNTIME
        // while the same name still rendered fine in `memo:`/`gutter:`, which
        // read the live wires instead of this check.
        let program = program_for_op(&template.name);
        for (field_name, value) in &template.op {
            if let serde_json::Value::String(s) = value {
                let bps = bindpoints::extract_bind_points(s)
                    .map_err(|e| format!("op '{}' field '{field_name}': {e}", template.name))?;
                for bp in &bps {
                    if let BindPoint::Reference {
                        name, qualifier, ..
                    } = bp
                    {
                        let resolvable = match qualifier {
                            BindQualifier::Bind => program.resolve_output(name).is_some(),
                            BindQualifier::Capture => capture_names.contains(name),
                            BindQualifier::Input => {
                                program.input_names().contains(&name.to_string())
                            }
                            BindQualifier::None => {
                                program.resolve_output(name).is_some()
                                    || capture_names.contains(name)
                                    || program.input_names().contains(&name.to_string())
                            }
                        };
                        if !resolvable {
                            errors.push(format!(
                                "unresolved bind point '{{{name}}}' in op '{}' field '{field_name}'. \
                                 Not found in Polydat bindings, captures, or inputs.",
                                template.name
                            ));
                        }
                    }
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        for e in &errors {
            crate::observer::log(crate::observer::LogLevel::Error, &format!("error: {e}"));
        }
        Err(format!("{} unresolved bind point(s)", errors.len()))
    }
}

impl FiberBuilder {
    /// Create a new fiber builder whose main kernel is the parent's own
    /// image bound under the parent, on the parent's engine.
    pub fn new(parent: &ScopeKernel) -> Self {
        Self::with_image(parent, None)
    }

    /// Create a new fiber builder whose main kernel runs `image` — the
    /// fiber engine's image of `parent`'s program — bound under
    /// `parent`; the parent's own image when `image` is `None`.
    /// Per-fiber state is fresh; cell handles are Arc-shared with the
    /// parent so writes propagate to the workload-root through the
    /// cascade.
    pub fn with_image(parent: &ScopeKernel, image: Option<Arc<dyn KernelProgram>>) -> Self {
        Self::with_scope(parent, image, Vec::new())
    }

    /// [`Self::with_image`], binding `scope_values` into the main kernel
    /// as it is built, before its consts initialize, and remembering
    /// them for the stanza-boundary [`Self::reset_captures`].
    pub fn with_scope(
        parent: &ScopeKernel,
        image: Option<Arc<dyn KernelProgram>>,
        scope_values: Vec<(String, Value)>,
    ) -> Self {
        let main_program = parent.program().clone();
        let image: Arc<dyn KernelProgram> = image.unwrap_or_else(|| parent.image().clone());
        let bindings = scope_bindings(&main_program, &scope_values);
        let main_kernel = polydat::kernel::bind_under(parent.kernel(), image, &bindings)
            .unwrap_or_else(|e| panic!("a fiber's main kernel failed to bind: {e}"));
        let scope_value_main_taken = scope_values
            .iter()
            .map(|(name, _)| takes_scope_value(&main_program, name))
            .collect();
        Self {
            main_kernel,
            cursor_names: Vec::new(),
            main_cursors: Default::default(),
            cursor_rows: Default::default(),
            main_program,
            scope_values,
            per_op: Vec::new(),
            scope_value_main_taken,
            needs_broadcast: false,
        }
    }

    /// Bind this fiber's kernel for each of the activity's `ops`, from
    /// the op's own binding (SRD-68 I-4, SRD-121). Positions match
    /// `ops`, so cycle-time dispatch indexes by `template_idx`.
    ///
    /// Each kernel descends from this fiber's main kernel, not from the
    /// op's shared canonical kernel, so there is one per-fiber chain
    /// (`main_kernel` → per-op kernel): computed outputs on the main
    /// kernel reach the op's through the scope chain, and per-fiber
    /// state (cycle, scope values) propagates without an external
    /// refresh (SRD-13f Stage 1).
    ///
    /// A kernel is instantiated from its op-template module on the
    /// fiber engine when the binding has one, carrying the module's
    /// `result:` write-throughs; otherwise it is bound from the
    /// binding's image.
    ///
    /// Called once per fiber, right after spawn, before any cycle runs.
    ///
    /// # Panics
    /// When an op's kernel cannot be instantiated or bound under the
    /// fiber's main kernel.
    pub fn attach(&mut self, ops: &[BoundOp]) {
        let scope_values = self.scope_values.clone();
        let mut per_op: Vec<FiberOp> = Vec::with_capacity(ops.len());
        for op in ops {
            let FiberSource {
                program,
                image,
                module,
            } = op.binding().source();
            // Scope values are bound with the kernel, before its consts
            // initialize; the indices are cached for `reset_captures`.
            let bindings = scope_bindings(program, &scope_values);
            let mut op_kernel = match module {
                Some(module) => module
                    .instantiate_under(
                        self.main_kernel.as_ref(),
                        crate::fiber_engine::fiber_engine(),
                        &bindings,
                    )
                    .unwrap_or_else(|e| panic!("per-op kernel failed to instantiate: {e}")),
                None => {
                    polydat::kernel::bind_under(self.main_kernel.as_ref(), image.clone(), &bindings)
                        .unwrap_or_else(|e| panic!("per-op kernel failed to bind: {e}"))
                }
            };
            let scope_value_taken: Vec<bool> = scope_values
                .iter()
                .map(|(name, _)| takes_scope_value(program, name))
                .collect();
            for init_name in program.const_outputs() {
                if op_kernel.output_type(init_name).is_none() {
                    continue;
                }
                // Const warmup is best-effort: a const whose freeze
                // fails here stays dirty and re-evals (or fails
                // visibly) at its first per-cycle use. But the failure
                // is never discarded silently — the enriched payload
                // goes to the session log so a broken const is
                // diagnosable before the per-cycle path trips over it.
                if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    op_kernel.pull(init_name);
                })) {
                    let msg = payload
                        .downcast_ref::<&'static str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "<non-string panic payload>".into());
                    crate::diag!(
                        crate::observer::LogLevel::Warn,
                        "const warmup pull '{init_name}' panicked during \
                         op-template kernel init (deferring to first \
                         per-cycle use): {msg}"
                    );
                }
            }
            let side_effecting = program
                .outputs_with_side_effects()
                .iter()
                .filter(|name| op_kernel.output_type(name).is_some())
                .map(|name| name.to_string())
                .collect();
            let cursors =
                crate::cursor_ordinals::KernelCursors::on(op_kernel.as_ref(), &self.cursor_names);
            per_op.push(FiberOp {
                kernel: op_kernel,
                cursors,
                program: program.clone(),
                side_effecting,
                scope_value_taken,
            });
        }
        // SRD-13f Push D: the main kernel publishes its outputs through
        // broadcast cells only when some op is bound against a program
        // of its own. An op that reads the phase's program evaluates the
        // same wires locally, so evaluating them on main as well is
        // redundant and harmful (side-effecting nodes like
        // `testkit_throw_at` would fire outside the per-op cascade
        // surface, losing the panic-to-error pipeline). An op with its
        // own program carries `extern <name>` slots for cross-scope
        // wires it does not replicate; those need main to compute and
        // broadcast the values through the cell.
        self.needs_broadcast = ops.iter().any(|op| op.binding().scope() == OpScope::Own);
        self.per_op = per_op;
    }

    /// The cycle-time wire surface for the op at `template_idx`: this
    /// fiber's kernel for it.
    ///
    /// # Panics
    /// When `template_idx` is not an op [`Self::attach`] was given.
    pub fn cycle_wires(&mut self, template_idx: usize) -> crate::wires::CycleWires<'_> {
        let op = &mut self.per_op[template_idx];
        let rows = crate::cursor_ordinals::RowCursors {
            cursors: op.cursors.clone(),
            rows: self.cursor_rows.clone(),
        };
        crate::wires::CycleWires::over(op.kernel.as_mut(), op.program.clone()).with_cursors(rows)
    }

    /// The cycle-time wire surface over this fiber's main kernel.
    pub fn main_wires(&mut self) -> crate::wires::CycleWires<'_> {
        let rows = crate::cursor_ordinals::RowCursors {
            cursors: self.main_cursors.clone(),
            rows: self.cursor_rows.clone(),
        };
        crate::wires::CycleWires::over(self.main_kernel.as_mut(), self.main_program.clone())
            .with_cursors(rows)
    }

    /// This fiber's kernel for the op at `template_idx`.
    ///
    /// # Panics
    /// When `template_idx` is not an op [`Self::attach`] was given.
    pub fn per_op_kernel(&self, template_idx: usize) -> &dyn Kernel {
        self.per_op[template_idx].kernel.as_ref()
    }

    /// This fiber's main kernel.
    pub fn main_kernel(&self) -> &dyn Kernel {
        self.main_kernel.as_ref()
    }

    /// The interpreter program this fiber's main kernel runs or was
    /// imaged from.
    pub fn program(&self) -> &Arc<PolydatProgram> {
        &self.main_program
    }

    /// Set coordinates and begin a new evaluation scope.
    ///
    /// Bounded by each kernel's coordinate count: the slice is
    /// truncated to the program's declared coordinate count
    /// before being written. A phase kernel with no
    /// coordinates (e.g. all bindings are invariant within the
    /// stanza, only externs declared) has `coord_count = 0`,
    /// so this becomes a no-op rather than clobbering the
    /// extern slots that follow.
    ///
    /// SRD-13d Phase 9: the same coordinates are also written to
    /// every per-op-template kernel that declares them as
    /// coords. Each kernel binds its own slot for each coordinate
    /// (cascaded from parent) so per-cycle propagation is a
    /// per-kernel `put_coordinates`, not a chain walk.
    pub fn put_coordinates(&mut self, coords: &[u64]) {
        let main_n = coords.len().min(self.main_kernel.coord_count());
        if main_n > 0 {
            self.main_kernel.put_coordinates(&coords[..main_n]);
        }
        for op in &mut self.per_op {
            let n = coords.len().min(op.kernel.coord_count());
            if n > 0 {
                op.kernel.put_coordinates(&coords[..n]);
            }
        }
    }

    /// Bind the phase's cursors, the driving cursor first and then the
    /// other targeted cursors (SRD 22, amendment 2026-12-15): each
    /// kernel's ordinal inputs for them are resolved once, here, for
    /// [`Self::set_source_item`] and [`Self::set_cursor_rows`] to write.
    /// Called after [`Self::attach`]; a later `attach` keeps them.
    pub(crate) fn bind_cursors(&mut self, cursors: Vec<String>) {
        self.main_cursors =
            crate::cursor_ordinals::KernelCursors::on(self.main_kernel.as_ref(), &cursors);
        for op in &mut self.per_op {
            op.cursors = crate::cursor_ordinals::KernelCursors::on(op.kernel.as_ref(), &cursors);
        }
        self.cursor_names = cursors;
    }

    /// The other cursors' ordinals for the op run about to be dispatched:
    /// row 0's are written into every kernel now, and the op's wires
    /// write each later row's as a batch advances to it
    /// ([`Self::cycle_wires`]). An empty `rows` is a phase with no other
    /// targeted cursor.
    pub(crate) fn set_cursor_rows(&mut self, rows: crate::cursor_ordinals::CursorRows) {
        self.main_cursors
            .put_row(self.main_kernel.as_mut(), &rows, 0);
        for op in &mut self.per_op {
            op.cursors.put_row(op.kernel.as_mut(), &rows, 0);
        }
        self.cursor_rows = rows;
    }

    /// Feed a source item into the fiber's kernels.
    ///
    /// Sets the ordinal as the coordinate input and injects field
    /// projections into the appropriate input slots (e.g.
    /// `base__ordinal`, `base__vector`). The ordinal write is
    /// skipped by kernels whose programs declare no coordinates
    /// (only externs and stanza-invariant bindings) rather than
    /// clobbering an extern slot. Field projections always write by
    /// name, so they're safe regardless of coordinate count.
    ///
    /// SRD-13d Phase 9: ordinal + fields propagate to every
    /// op-template kernel that declares matching slots.
    pub fn set_source_item(&mut self, item: &polydat::iteration::source::SourceItem) {
        if self.main_kernel.coord_count() > 0 {
            self.main_kernel.put_coordinates(&[item.ordinal]);
        }
        // The item is the driving cursor's: its ordinal is cursor 0's.
        self.main_cursors
            .put(self.main_kernel.as_mut(), 0, item.ordinal);
        // Source items carry typed values from their upstream
        // DataSource; one the slot's type cannot take, converted or
        // not, means the source produced an incompatible value, which
        // is a fail-loud condition.
        for (name, value) in &item.fields {
            if self.main_program.find_input(name).is_some() {
                crate::wires::write_input(self.main_kernel.as_mut(), name, value.clone())
                    .unwrap_or_else(|e| {
                        panic!("source item field '{name}' failed typed write: {e}")
                    });
            }
        }
        // Cell-bound cross-fiber visibility is substrate-owned via the
        // per-cell revision counter + per-scope intent-dirty vector
        // (polydat/docs/design/cross_fiber_invalidation.md): ancestor
        // writes through a `SharedCell` bump the cell's revision and
        // set its intent bit, and the evaluator re-checks both before
        // serving a memoized result. No host-side refresh call needed.
        for op in &mut self.per_op {
            if op.kernel.coord_count() > 0 {
                op.kernel.put_coordinates(&[item.ordinal]);
            }
            op.cursors.put(op.kernel.as_mut(), 0, item.ordinal);
            for (name, value) in &item.fields {
                if op.program.find_input(name).is_some() {
                    crate::wires::write_input(op.kernel.as_mut(), name, value.clone())
                        .unwrap_or_else(|e| {
                            panic!("source item field '{name}' failed typed write: {e}")
                        });
                }
            }
        }
        if self.needs_broadcast {
            self.main_kernel.publish_broadcasts();
        }
    }

    /// Reset capture inputs to defaults. Called at stanza
    /// boundaries to prevent capture leakage across stanzas.
    /// Coordinates and cell-bound slots are not reset. Scope-bound
    /// iter-var inputs (set by [`OpBuilder::create_fiber_builder`])
    /// are re-applied after the reset so the iteration's bound
    /// values survive the boundary.
    pub fn reset_captures(&mut self) {
        self.main_kernel.reset_inputs();
        for ((name, value), &taken) in self
            .scope_values
            .iter()
            .zip(self.scope_value_main_taken.iter())
        {
            if taken {
                crate::wires::write_input(self.main_kernel.as_mut(), name, value.clone())
                    .unwrap_or_else(|e| panic!("scope value '{name}' failed typed write: {e}"));
            }
        }
        for op in &mut self.per_op {
            op.kernel.reset_inputs();
            for ((name, value), &taken) in self.scope_values.iter().zip(&op.scope_value_taken) {
                if taken {
                    crate::wires::write_input(op.kernel.as_mut(), name, value.clone())
                        .unwrap_or_else(|e| panic!("scope value '{name}' failed typed write: {e}"));
                }
            }
        }
    }

    /// Invalidate all state: every step, a side channel included,
    /// runs again when next pulled. Provides "clean slate" semantics.
    pub fn invalidate_all(&mut self) {
        self.main_kernel.invalidate_all();
        for op in &mut self.per_op {
            op.kernel.invalidate_all();
        }
    }

    /// Store a captured value into the main kernel's input slot `name`.
    /// Returns `true` when the slot exists and took the value, `false`
    /// when the program has no such input or the value could not be
    /// converted to its type (value dropped).
    pub fn capture(&mut self, name: &str, value: Value) -> bool {
        match self.main_program.find_input(name) {
            Some(_) => crate::wires::write_input(self.main_kernel.as_mut(), name, value).is_ok(),
            None => false,
        }
    }

    /// SRD-68 Push 5d: position-indexed write into the per-fiber
    /// op-template kernel slot. Used by the cycle dispatch's
    /// post-execute capture flow to feed result-binding inputs
    /// (`body` / `count` / `ok` and any captures) into the kernel
    /// before [`Self::commit_op_template_write_throughs_for_idx`]
    /// fans the computed values up through parent `shared` cells.
    ///
    /// No-op returning `false` when (a) the op's program declares no
    /// input slot for `name` (the closure-binding economy dropped it
    /// because the source doesn't reference it), or (b) the value could
    /// not be converted to the slot's type.
    pub fn write_op_template_input_for_idx(
        &mut self,
        template_idx: usize,
        name: &str,
        value: Value,
    ) -> bool {
        let FiberOp {
            kernel, program, ..
        } = &mut self.per_op[template_idx];
        let Some(idx) = program.find_input(name) else {
            if nmbrs_dirty_debug_enabled() && name == "body" {
                let inputs = program.input_names();
                eprintln!(
                    "DIRTY: write body template={template_idx} NO_SLOT in_count={} names={:?}",
                    inputs.len(),
                    inputs
                );
            }
            return false;
        };
        if nmbrs_dirty_debug_enabled() && name == "body" {
            let display = value.to_display_string();
            let head: String = display.chars().take(48).collect();
            eprintln!(
                "DIRTY: write body template={template_idx} idx={idx} in_count={} \
                 head=\"{head}\"",
                program.input_names().len()
            );
        }
        crate::wires::write_input(kernel.as_mut(), name, value).is_ok()
    }

    /// SRD-68 Push 5d: position-indexed Rule 2 write-through commit.
    /// Pulls every `__write_<X>` and stores its value through the
    /// cell-bound input slot for `<X>`, propagating each result-
    /// binding LHS value to the parent's `SharedCell` (and from
    /// there to any sibling phase that imports the same name).
    /// No-op when the kernel carries no write-throughs (typical
    /// for ops without `result:`).
    ///
    /// Errors when a write-through violates cell type stability
    /// (scope_model.md §"Type stability") — surfaced by the fiber
    /// loop as a phase-stopping workload bug (it is deterministic:
    /// every subsequent cycle would repeat it).
    pub fn commit_op_template_write_throughs_for_idx(
        &mut self,
        template_idx: usize,
    ) -> Result<(), String> {
        if polydat::library::debug_nodes_enabled() {
            crate::observer::log(
                crate::observer::LogLevel::Debug,
                &format!("commit_op_template_write_throughs_for_idx: idx {template_idx}"),
            );
        }
        self.per_op[template_idx]
            .kernel
            .commit_write_throughs()
            .map_err(|e| e.to_string())
    }

    /// Per-cycle: pull the op-template kernel's **side-effecting**
    /// outputs at `template_idx` so side-effecting nodes (`log_info`
    /// and friends) actually evaluate. Without this, captured wires
    /// whose only consumer is a write-through are pulled by
    /// `commit_write_throughs`, but captured wires that aren't shared
    /// with a parent never get pulled — their compute chain (including
    /// any side-effecting nodes inside it) stays dormant, and the
    /// diagnostic the workload asked for never fires.
    ///
    /// Only outputs whose cone contains a `Purity::SideChannel` node are
    /// pulled (the set is precomputed at attach time,
    /// [`PolydatProgram::outputs_with_side_effects`]). A side-effect-free
    /// output is **not** pulled here: re-evaluating it would do nothing,
    /// and for a volatile metric reader (a `metricsql_*` / `metric`
    /// objective binding) it would issue a live metrics query *every
    /// cycle*. Such values are evaluated only when actually consumed.
    /// No-op when the kernel has no side-effecting outputs.
    pub fn pull_all_op_template_outputs_for_idx(&mut self, template_idx: usize) {
        let op = &mut self.per_op[template_idx];
        for name in &op.side_effecting {
            let _ = op.kernel.pull(name);
        }
    }

    /// Materialize a [`PullPlan`] against this fiber's main kernel.
    /// O(plan_len) on the hot path, no name hashing — the plan
    /// holds pre-resolved indices.
    ///
    /// This is the cycle-time read path used by every wrapper that
    /// holds [`PullHandle`]s registered into the corresponding
    /// [`ScopeFixture`] at init (SRD 31 §"Pull plan vs bind plan",
    /// SRD 32 §"Init-Time Fixture and Consumer Self-Registration").
    ///
    /// [`PullPlan`]: crate::fixture::PullPlan
    /// [`PullHandle`]: crate::fixture::PullHandle
    /// [`ScopeFixture`]: crate::fixture::ScopeFixture
    pub fn resolve_pulls(
        &mut self,
        plan: &crate::fixture::PullPlan,
    ) -> crate::fixture::ResolvedPulls {
        plan.resolve(self.main_kernel.as_mut())
    }

    /// Resolve `op`'s pull plan against this fiber's kernel for it, the
    /// op at `template_idx` of the ops [`Self::attach`] was given.
    ///
    /// The plan's indices are the binding's program's, and the kernel
    /// was bound from that same binding, so nothing is compared here
    /// (SRD-121 B4).
    ///
    /// # Panics
    /// When `template_idx` is not an op [`Self::attach`] was given.
    pub fn resolve_op_pulls(
        &mut self,
        template_idx: usize,
        op: &BoundOp,
    ) -> crate::fixture::ResolvedPulls {
        op.plan().resolve(self.per_op[template_idx].kernel.as_mut())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polydat::compile::assembly::{PolydatAssembler, WireRef};
    use polydat::library::arithmetic::Mod;
    use polydat::library::hash::Hash;

    fn make_kernel() -> ScopeKernel {
        let mut asm = PolydatAssembler::new(vec!["cycle".into()]);
        asm.add_node(
            "hashed",
            Box::new(Hash::new()),
            vec![WireRef::input("cycle")],
        );
        asm.add_node(
            "user_id",
            Box::new(Mod::new(1_000_000)),
            vec![WireRef::node("hashed")],
        );
        asm.add_output("user_id", WireRef::node("user_id"));
        asm.add_output("hashed", WireRef::node("hashed"));
        asm.compile_interpreter().unwrap().into()
    }

    /// A dispenser that does nothing: the fiber tests bind ops, they do
    /// not run them.
    struct Idle;
    impl crate::adapter::OpDispenser for Idle {
        fn execute<'a>(
            &'a self,
            _cycle: u64,
            _ctx: &'a crate::fixture::ExecCtx<'a>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<crate::adapter::OpResult, crate::adapter::ExecutionError>,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async move { Ok(crate::adapter::OpResult::default()) })
        }
    }

    /// `binding` as an op with no wrappers.
    fn bound(binding: OpBinding) -> BoundOp {
        let plan = crate::fixture::ScopeFixture::new(binding.program().clone()).seal();
        BoundOp::new(Arc::new(Idle), binding, plan)
    }

    /// SRD-13f Stage 1 gate: the per-fiber kernel chain is a single
    /// linear descent. A fiber's kernel for an op is bound under that
    /// fiber's main kernel; it is not the op's shared canonical kernel,
    /// and no two fibers share one. Inner reads of cross-scope wires
    /// depend on the chain being per-fiber so cell-attached values reach
    /// inner through outer's per-fiber pull writes.
    #[test]
    fn per_fiber_chain_is_linear_and_unshared() {
        let builder = OpBuilder::new(make_kernel());
        let ops = vec![bound(builder.bind_op("an_op_with_no_matter"))];
        assert_eq!(ops[0].binding().scope(), OpScope::Phase);
        let canonical_kernel = ops[0].binding().kernel().clone();

        let mut fiber_a = builder.create_fiber_builder();
        fiber_a.attach(&ops);
        let mut fiber_b = builder.create_fiber_builder();
        fiber_b.attach(&ops);

        let per_op_a = fiber_a.per_op_kernel(0);
        let per_op_b = fiber_b.per_op_kernel(0);

        // SRD-13f invariant: each fiber's per-op kernel is a
        // distinct per-fiber instance, neither of them
        // pointing to the shared canonical kernel.
        assert!(
            !std::ptr::eq(
                per_op_a as *const dyn Kernel as *const (),
                canonical_kernel.as_ref() as *const dyn polydat::Kernel as *const ()
            ),
            "per_op_a must be a distinct per-fiber instance, \
             not the shared canonical",
        );
        assert!(
            !std::ptr::eq(
                per_op_b as *const dyn Kernel as *const (),
                canonical_kernel.as_ref() as *const dyn polydat::Kernel as *const ()
            ),
            "per_op_b must be a distinct per-fiber instance, \
             not the shared canonical",
        );
        assert!(
            !std::ptr::eq(
                per_op_a as *const dyn Kernel as *const (),
                per_op_b as *const dyn Kernel as *const ()
            ),
            "fiber A and fiber B must each have their own \
             per-op kernel instance",
        );
    }

    /// SRD 11 §"Init Binding Contract" Plan B verification:
    /// after the activation kernel pulls an init binding, the
    /// pulled value must propagate to every fiber via
    /// `init_overrides`, and per-fiber pulls must read the seeded
    /// buffer rather than re-firing the eval.
    #[test]
    fn init_binding_fires_once_across_many_fibers() {
        use std::sync::Arc as StdArc;
        use std::sync::atomic::{AtomicU64, Ordering};

        // Counting custom node: bumps a shared counter on every
        // eval call, returns U64(42). Tracks how many times its
        // eval body actually runs across the test.
        struct CountingNode {
            meta: polydat::ast::NodeMeta,
            calls: StdArc<AtomicU64>,
        }
        impl polydat::ast::PolydatNode for CountingNode {
            fn meta(&self) -> &polydat::ast::NodeMeta {
                &self.meta
            }
            fn eval(&self, _inputs: &[Value], outputs: &mut [Value]) {
                self.calls.fetch_add(1, Ordering::Relaxed);
                outputs[0] = Value::U64(42);
            }
        }

        let calls = StdArc::new(AtomicU64::new(0));
        let mut asm = PolydatAssembler::new(vec!["cycle".into()]);
        // Compile-const seed expression — wires empty.
        asm.add_node(
            "ticks",
            Box::new(CountingNode {
                meta: polydat::ast::NodeMeta {
                    name: "ticks".into(),
                    outs: vec![polydat::ast::Port::new(
                        "output",
                        polydat::ast::PortType::U64,
                    )],
                    ins: vec![],
                },
                calls: calls.clone(),
            }),
            vec![],
        );
        asm.add_output("ticks", WireRef::node("ticks"));
        asm.mark_const_output("ticks");

        let mut kernel = asm.compile_interpreter().expect("compile");
        // Plan B normally runs in the executor; for this unit test
        // we simulate it by pulling the init binding once on the
        // activation kernel.
        let v = kernel.pull_ref("ticks").clone();
        assert_eq!(v, Value::U64(42));
        let after_pull = calls.load(Ordering::Relaxed);
        // The fold pass evaluates the node once, then ConstU64
        // replaces it (init binding is pure compile-const here),
        // so subsequent state pulls return the leaf const without
        // re-eval. Assert the call count never grows from here.
        let builder = OpBuilder::new(kernel);

        // Spawn many fibers, each pulls the init binding. None
        // should trigger an eval — the post-fold leaf-const path
        // returns the constant directly.
        for _ in 0..32 {
            let mut fiber = builder.create_fiber_builder();
            fiber.put_coordinates(&[0]);
            let pulled = {
                use crate::wires::WireSource as _;
                fiber.main_wires().get("ticks").expect("ticks resolves")
            };
            assert_eq!(pulled, Value::U64(42));
        }
        let after_fibers = calls.load(Ordering::Relaxed);
        assert_eq!(
            after_pull, after_fibers,
            "init binding 'ticks' eval must not re-fire across fibers \
             (eval calls before fibers: {after_pull}, after 32 fibers: {after_fibers})"
        );
        // Independent: confirm the eval ran at most once during
        // compile-time fold + the activation pull.
        assert!(
            after_fibers <= 1,
            "expected at most one eval across compile fold + activation pull, got {after_fibers}"
        );
    }

    /// The fiber engine carries the scope tree: the phase scope, a
    /// fiber's main kernel bound under it, and a per-op kernel
    /// instantiated from its op-template module all run off the
    /// interpreter — and every value they compute is the interpreter's.
    #[test]
    fn fiber_kernels_run_on_the_fiber_engine_with_interpreter_values() {
        use crate::wires::WireSource as _;
        use polydat::kernel::subcontext::{BodyFragment, SubcontextBuilder};

        let phase_src = "input cycle: u64
h := mod(hash(cycle), 1000)
";
        let phase = Arc::new(ScopeKernel::compile(phase_src).expect("phase"));
        let reference_phase = Arc::new(ScopeKernel::from(
            crate::interpreter_kernel(phase_src).expect("reference phase"),
        ));

        let mut op = SubcontextBuilder::under(phase.kernel());
        op.body(BodyFragment::PolydatSource(
            "extern h: u64
scaled := h * 3 + 1
"
            .into(),
        ));
        let module = Arc::new(op.finalize().expect("op-template module"));
        let programs =
            || std::collections::HashMap::from([("op".to_string(), module.program().clone())]);

        let native = OpBuilder::new(phase.clone())
            .with_op_template_programs(programs())
            .with_op_template_modules([("op".to_string(), module.clone())]);
        let interpreted = OpBuilder::new(reference_phase).with_op_template_programs(programs());
        let native_ops = vec![bound(native.bind_op("op"))];
        let interpreted_ops = vec![bound(interpreted.bind_op("op"))];
        assert_eq!(native_ops[0].binding().scope(), OpScope::Own);
        let mut fiber = native.create_fiber_builder();
        fiber.attach(&native_ops);
        let mut reference = interpreted.create_fiber_builder();
        reference.attach(&interpreted_ops);

        let on_interpreter = |k: &dyn Kernel| matches!(k.engine(), polydat::Engine::Interpreter(_));
        assert!(
            !on_interpreter(phase.kernel()),
            "phase scope on {}",
            phase.engine()
        );
        assert!(
            !on_interpreter(fiber.main_kernel()),
            "main kernel on {}",
            fiber.main_kernel().engine()
        );
        let per_op = fiber.per_op_kernel(0);
        assert!(
            !on_interpreter(per_op),
            "per-op kernel on {}",
            per_op.engine()
        );
        assert!(on_interpreter(reference.main_kernel()));
        assert!(on_interpreter(reference.per_op_kernel(0)));

        for cycle in [0, 1, 7, 1_000_003] {
            fiber.put_coordinates(&[cycle]);
            reference.put_coordinates(&[cycle]);
            fiber.set_source_item(&polydat::iteration::source::SourceItem {
                ordinal: cycle,
                fields: Vec::new(),
            });
            reference.set_source_item(&polydat::iteration::source::SourceItem {
                ordinal: cycle,
                fields: Vec::new(),
            });
            for name in ["h", "scaled"] {
                assert_eq!(
                    fiber.cycle_wires(0).get(name),
                    reference.cycle_wires(0).get(name),
                    "'{name}' at cycle {cycle}"
                );
            }
        }
    }
}
