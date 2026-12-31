// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A node of nmbrs's scope tree: a kernel on the fiber engine, beside the
//! interpreter program scope synthesis reads.
//!
//! polydat splits a scope in two (native_scope_trees.md §2): the analysis
//! program — which inputs are coordinates, what a child re-emits from its
//! parent, checkpoint identity, the describe views — and the kernel that
//! runs, on any engine. A [`ScopeKernel`] keeps both. Synthesis reads
//! [`ScopeKernel::program`]; everything that evaluates goes through the
//! engine-neutral `Kernel` the type dereferences to, and children are
//! bound under it with `bind_under` / `instantiate_under`.
//!
//! The running kernel is on [`crate::fiber_engine::fiber_engine`] when the
//! engine's image has the program's inputs and listed outputs
//! (`fiber_engine::agrees`), and on the interpreter otherwise. A child
//! scope reads its parent's names, and polydat refuses one it reads that
//! neither declares. A scope has its parent's coordinates
//! ([`ScopeKernel::build_under`]); the first scope to take any infers them
//! from its body (`crate::inferred_inputs`).

use std::sync::Arc;

use polydat::Kernel;
use polydat::ast::Value;
use polydat::kernel::interp::{KernelLookup, Lookup};
use polydat::kernel::{KernelProgram, PolydatKernel, PolydatProgram};

use crate::fiber_engine::OpTemplateModule;

/// A scope kernel and the interpreter program it stands for.
pub struct ScopeKernel {
    kernel: Box<dyn Kernel>,
    /// The analysis program; positions agree with `kernel`'s.
    program: Arc<PolydatProgram>,
    /// The program `kernel` runs, which an iteration of this scope binds.
    image: Arc<dyn KernelProgram>,
    /// The module a source-built scope finalized to: another instance
    /// carries its write-throughs.
    module: Option<Arc<OpTemplateModule>>,
    /// The programs of the scopes around this one, nearest first: what
    /// [`Self::inclusion_chain`] reads. Empty for a scope built under no
    /// scope kernel (a root, a fixture).
    around: Vec<Arc<PolydatProgram>>,
    /// Whether the scope's coordinates were inferred from the names its
    /// body reads ([`Self::build_under`]) and not declared. A scope
    /// made outside the tree's construction (a root compiled directly, a
    /// fixture) reports none.
    inferred: bool,
}

impl std::fmt::Debug for ScopeKernel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeKernel")
            .field("engine", &self.kernel.engine())
            .field("outputs", &self.program.output_names())
            .finish()
    }
}

impl std::ops::Deref for ScopeKernel {
    type Target = dyn Kernel;
    fn deref(&self) -> &Self::Target {
        self.kernel.as_ref()
    }
}

impl std::ops::DerefMut for ScopeKernel {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.kernel.as_mut()
    }
}

impl From<PolydatKernel> for ScopeKernel {
    /// An interpreter kernel as a scope: a kernel standing outside the
    /// tree's construction (a test fixture, a probe) that a scope is
    /// bound under.
    fn from(kernel: PolydatKernel) -> Self {
        let program = kernel.program().clone();
        Self {
            image: program.clone(),
            program,
            kernel: Box::new(kernel),
            module: None,
            around: Vec::new(),
            inferred: false,
        }
    }
}

impl ScopeKernel {
    /// A root scope compiled from source: `interpreter` is the compiled
    /// kernel, and `image` the fiber engine's program for the same source
    /// and options, when it can stand in for `interpreter`'s program
    /// ([`crate::fiber_engine::source_image`]).
    pub fn root(interpreter: PolydatKernel, image: Option<Arc<dyn KernelProgram>>) -> Self {
        match image {
            Some(image) => Self {
                program: interpreter.program().clone(),
                kernel: image.clone().create_kernel(),
                image,
                module: None,
                around: Vec::new(),
                inferred: false,
            },
            None => Self::from(interpreter),
        }
    }

    /// A root scope compiled from `source` with default options
    /// ([`crate::bindings::compile_scope_kernel`]).
    pub fn compile(source: &str) -> Result<Self, String> {
        crate::bindings::compile_scope_kernel(source, &Default::default())
    }

    /// A child scope built from source matter under `parent` — the
    /// any-engine form of `build_subscope` (native_scope_trees.md §5):
    /// the matter finalizes to a module, which is instantiated under
    /// `parent`. Strict mode refuses a const that silently fell through
    /// to an outer value, as `build_subscope` does.
    ///
    /// The child has the parent's coordinates (SRD-10 §"Names a Scope
    /// Reads"): its source declares them unless it declares inputs of
    /// its own. polydat gives a module a coordinate of its parent only
    /// where the module's body reads it (subcontext_construction.md
    /// §2.5), so a scope whose body reads none would have none, and the
    /// scopes beneath it could not read what the scopes above it have.
    pub fn build_under(parent: &dyn Kernel, matter: SourceMatter) -> Result<Self, String> {
        use polydat::kernel::subcontext::{
            ContractViolation, RootMarker, SourceContext, SubcontextBuilder,
        };
        let SourceMatter {
            label,
            body,
            inherited_outputs,
            options,
            result_bindings,
            infers_coordinates,
        } = matter;
        let strict = options.strict;
        // The first scope to take coordinates infers them from the names
        // its body reads, as a top-level program does; polydat refuses
        // any other name a module reads and nothing declares. Strict mode
        // infers nothing: every input is declared.
        let infer = infers_coordinates
            && !strict
            && crate::inferred_inputs::infers_coordinates(parent, &body);
        let mut builder: SubcontextBuilder<RootMarker> = SubcontextBuilder::under(parent);
        builder
            .context(SourceContext::new(label.clone()))
            .mark_inherited_outputs(inherited_outputs)
            .with_compile_options(options)
            .infer_coordinates(infer)
            .body(declare_chain_coordinates(parent, body));
        if let Some(src) = result_bindings {
            builder
                .add_result_bindings(&src)
                .map_err(|e| e.to_string())?;
        }
        let module = Arc::new(builder.finalize().map_err(|e| e.to_string())?);
        let program = module.program().clone();
        let image = crate::fiber_engine::module_image(&module, &label)
            .unwrap_or_else(|| program.clone() as Arc<dyn KernelProgram>);
        let kernel = module
            .instantiate_under(parent, image.engine(), &[])
            .map_err(|e| e.to_string())?;
        if infer {
            crate::inferred_inputs::one_inferred_input(kernel.as_ref())?;
        }
        let scope = Self {
            kernel,
            program,
            image,
            module: Some(module),
            around: Vec::new(),
            inferred: infer,
        };
        if strict {
            let fell_through = scope.silent_fall_throughs();
            if !fell_through.is_empty() {
                return Err(ContractViolation::StrictNonePropagation {
                    bindings: fell_through,
                    site: SourceContext::new(label),
                }
                .to_string());
            }
        }
        Ok(scope)
    }

    /// [`Self::build_under`] a parent scope, then write each of the
    /// parent's input values into the child's input of the same name —
    /// how every synthesized scope (phase, for_each, do-loop, op
    /// template) is built. A value the child's input refuses is an error.
    /// The child knows the scopes around it, for [`Self::inclusion_chain`].
    pub fn synthesize_under(parent: &ScopeKernel, matter: SourceMatter) -> Result<Self, String> {
        let mut child = Self::build_under(parent.kernel(), matter)?;
        polydat::kernel::propagate_inputs(parent.kernel(), child.kernel_mut())
            .map_err(|e| e.to_string())?;
        child.around = std::iter::once(parent.program.clone())
            .chain(parent.around.iter().cloned())
            .collect();
        Ok(child)
    }

    /// Another instance of this scope's program under `parent`, with
    /// `bindings` written into its inputs first — the any-engine form of
    /// `for_iteration(canonical, parent, bindings)`, and of
    /// `build_subscope` with program matter.
    pub fn bind_under(
        &self,
        parent: &dyn Kernel,
        bindings: &[(String, Value)],
    ) -> Result<Self, String> {
        let kernel = match &self.module {
            Some(module) => module.instantiate_under(parent, self.image.engine(), bindings),
            None => polydat::kernel::bind_under(parent, self.image.clone(), bindings),
        }
        .map_err(|e| e.to_string())?;
        Ok(self.with_kernel(kernel))
    }

    /// A copy of this scope with its state — inputs, outputs, cells
    /// shared (native_scope_trees.md §4): a fiber's starting kernel, an
    /// activation scope, a probe that leaves this one undisturbed.
    pub fn fork(&self) -> Self {
        self.with_kernel(self.kernel.fork())
    }

    fn with_kernel(&self, kernel: Box<dyn Kernel>) -> Self {
        Self {
            kernel,
            program: self.program.clone(),
            image: self.image.clone(),
            module: self.module.clone(),
            around: self.around.clone(),
            inferred: self.inferred,
        }
    }

    /// The input this scope inferred from the names its body reads:
    /// the one coordinate of a scope that was first to take coordinates
    /// and declared none (SRD-10 §"Names a Scope Reads"). `None` for a
    /// scope that declared its inputs, took its parent's, or has none.
    pub fn inferred_input(&self) -> Option<String> {
        if !self.inferred {
            return None;
        }
        self.kernel
            .input_names()
            .into_iter()
            .take(self.kernel.coord_count())
            .next()
    }

    /// The statements that bind `name` for each cycle, from the nearest
    /// scope that binds it — this one or one around it — for a scope
    /// beneath to include as local matter (SRD-13f case 3). The order and
    /// the meaning of `excluded` are `local_inclusion_chain`'s.
    ///
    /// A scope between a reader and the scope that binds the name has the
    /// name only as one it inherits: an extern the cascade declared so
    /// that the name reaches the scopes beneath. Nothing positions that
    /// scope for a cycle, so it has no value to hand down, and the
    /// binding is taken from the scope that has it. The walk stops at the
    /// first scope where the name is the scope's own (an iteration
    /// variable, a const or an extern it declares), which shadows any
    /// binding further out. Empty when no scope reached binds the name.
    pub fn inclusion_chain(
        &self,
        name: &str,
        excluded: &std::collections::HashSet<String>,
    ) -> Vec<&polydat::dsl::ast::Statement> {
        let mut holder = &self.program;
        let mut chain = holder.local_inclusion_chain(name, excluded);
        for program in &self.around {
            if !chain.is_empty() || !holder.is_inherited(name) {
                break;
            }
            holder = program;
            chain = holder.local_inclusion_chain(name, excluded);
        }
        chain
    }

    /// The interpreter program this scope stands for: what synthesis and
    /// checkpoint identity read.
    pub fn program(&self) -> &Arc<PolydatProgram> {
        &self.program
    }

    /// The program the running kernel is on.
    pub fn image(&self) -> &Arc<dyn KernelProgram> {
        &self.image
    }

    /// The module a source-built scope finalized to, from which each
    /// fiber instantiates its own kernel with the module's write-throughs.
    pub fn module(&self) -> Option<&Arc<OpTemplateModule>> {
        self.module.as_ref()
    }

    /// The running kernel.
    pub fn kernel(&self) -> &dyn Kernel {
        self.kernel.as_ref()
    }

    /// The running kernel, for a holder of a bare `dyn Kernel` — an
    /// adapter's canonical kernel. Its `program_id` is this scope's.
    pub fn into_kernel(self) -> Box<dyn Kernel> {
        self.kernel
    }

    /// The running kernel, mutably.
    pub fn kernel_mut(&mut self) -> &mut dyn Kernel {
        self.kernel.as_mut()
    }

    /// A name's value in this scope without evaluating anything: a
    /// const's value, an input, a value the build folded. A computed
    /// output is not a scope value, before or after a pull, on any
    /// engine; [`Self::pull_value`] evaluates one.
    pub fn lookup(&self, name: &str) -> Option<Value> {
        KernelLookup::new(self.kernel.as_ref()).lookup(name)
    }

    /// A name's value, evaluating a computed output on a fork so this
    /// scope's state is undisturbed: [`Self::lookup`] first, then a pull.
    pub fn pull_value(&self, name: &str) -> Option<Value> {
        self.lookup(name).or_else(|| {
            self.kernel.output_type(name)?;
            Some(self.kernel.fork().pull(name))
        })
    }

    /// The values this scope's inputs hold, by name, for writing into
    /// other kernels: every input with a value except a const's slot,
    /// which only initialization writes (each kernel the values go into
    /// initializes its own consts from them).
    pub fn scope_values(&self) -> Vec<(String, Value)> {
        self.program
            .input_names()
            .into_iter()
            .enumerate()
            .filter(|(i, _)| self.program.input_kind(*i) != Some(polydat::kernel::InputKind::Const))
            .filter_map(|(_, name)| match self.kernel.input_value(&name) {
                Some(Value::None) | None => None,
                Some(value) => Some((name, value)),
            })
            .collect()
    }

    /// The consts whose expression evaluated to none, so their value is
    /// the outer scope's: each const's expression output
    /// (`__init_<name>`) pulled on a fork.
    fn silent_fall_throughs(&self) -> Vec<String> {
        let mut probe: Option<Box<dyn Kernel>> = None;
        let inits = self.kernel.const_inits();
        self.program
            .const_outputs()
            .into_iter()
            .filter(|name| {
                let own = inits
                    .iter()
                    .find(|c| c.name == *name)
                    .map_or(*name, |c| c.source.as_str());
                if self.kernel.output_type(own).is_none() {
                    return false;
                }
                let probe = probe.get_or_insert_with(|| self.kernel.fork());
                matches!(probe.pull(own), Value::None)
            })
            .map(str::to_string)
            .collect()
    }
}

/// What a holder of a shared scope accepts: a scope kernel, one already
/// shared, or an interpreter kernel standing in for a scope.
pub trait IntoSharedScope {
    /// The scope, shared.
    fn into_shared_scope(self) -> Arc<ScopeKernel>;
}

impl IntoSharedScope for ScopeKernel {
    fn into_shared_scope(self) -> Arc<ScopeKernel> {
        Arc::new(self)
    }
}

impl IntoSharedScope for Arc<ScopeKernel> {
    fn into_shared_scope(self) -> Arc<ScopeKernel> {
        self
    }
}

impl IntoSharedScope for PolydatKernel {
    fn into_shared_scope(self) -> Arc<ScopeKernel> {
        Arc::new(ScopeKernel::from(self))
    }
}

impl Lookup for ScopeKernel {
    fn lookup_declared(&self, name: &str) -> Option<polydat::derive_support::DeclaredValue> {
        KernelLookup::new(self.kernel.as_ref()).lookup_declared(name)
    }

    fn ledger(&self) -> &Arc<polydat::kernel::CompileLedger> {
        self.kernel.ledger()
    }
}

/// Source matter for [`ScopeKernel::build_under`]: what
/// `PolydatMatter::builder().source(..)` carried.
pub struct SourceMatter {
    /// The scope's label, for diagnostics.
    pub label: String,
    /// The scope's body.
    pub body: polydat::kernel::subcontext::BodyFragment,
    /// Outputs the scope re-emits from its parent rather than declares.
    pub inherited_outputs: Vec<String>,
    /// Compile options.
    pub options: polydat::dsl::CompileOptions,
    /// `result:` bindings, when the scope has any.
    pub result_bindings: Option<String>,
    /// Whether the scope takes coordinates of its own when its parent has
    /// none and its body declares no `input`: the names its body reads
    /// that nothing declares, as a top-level program's are
    /// (`crate::inferred_inputs`). A scope that
    /// only reads its parent's names, such as a predicate, takes none.
    pub infers_coordinates: bool,
}

impl SourceMatter {
    /// Matter from Polydat source text.
    pub fn source(
        label: impl Into<String>,
        source: impl Into<String>,
        options: polydat::dsl::CompileOptions,
    ) -> Self {
        Self {
            label: label.into(),
            body: polydat::kernel::subcontext::BodyFragment::PolydatSource(source.into()),
            inherited_outputs: Vec::new(),
            options,
            result_bindings: None,
            infers_coordinates: true,
        }
    }

    /// Matter from built statements (SRD-84 graph matter).
    pub fn statements(
        label: impl Into<String>,
        statements: Vec<polydat::dsl::ast::Statement>,
        options: polydat::dsl::CompileOptions,
    ) -> Self {
        Self {
            label: label.into(),
            body: polydat::kernel::subcontext::BodyFragment::Statements(statements),
            inherited_outputs: Vec::new(),
            options,
            result_bindings: None,
            infers_coordinates: true,
        }
    }

    /// Mark `names` as re-emitted from the parent.
    pub fn inherited(mut self, names: Vec<String>) -> Self {
        self.inherited_outputs = names;
        self
    }

    /// Attach `result:` bindings.
    pub fn results(mut self, source: impl Into<String>) -> Self {
        self.result_bindings = Some(source.into());
        self
    }

    /// A scope that reads only its parent's names and takes no
    /// coordinates of its own: a name it reads that the parent lacks is
    /// refused, whatever coordinates the parent has.
    pub fn reads_only(mut self) -> Self {
        self.infers_coordinates = false;
        self
    }
}

/// A scope's source with its parent's coordinates declared, each with the
/// type the parent declares it by. A scope's coordinates are its parent's,
/// positioned through the kernel chain, whether or not its own body reads
/// them, so that the scopes beneath it have them too. That is the only
/// reason for the declarations: strict mode asks for none of a source
/// that reads no input (SRD-15 §"Input Declaration"). A body that
/// declares its own inputs, or a parent with no coordinates, is left as
/// it is, and so is a body given as statements, which a predicate is;
/// the declarations follow any leading `pragma` lines.
fn declare_chain_coordinates(
    parent: &dyn Kernel,
    body: polydat::kernel::subcontext::BodyFragment,
) -> polydat::kernel::subcontext::BodyFragment {
    use polydat::kernel::subcontext::BodyFragment;
    let BodyFragment::PolydatSource(source) = body else {
        return body;
    };
    let coords = parent.coord_count();
    if coords == 0 || source.lines().any(|l| l.trim_start().starts_with("input ")) {
        return BodyFragment::PolydatSource(source);
    }
    let declarations: String = parent.input_names()[..coords]
        .iter()
        .map(|name| {
            let port_type = parent
                .input_port_type(name)
                .unwrap_or(polydat::ast::PortType::U64);
            format!("input {name}: {port_type}\n")
        })
        .collect();
    let pragmas: String = source
        .lines()
        .take_while(|l| l.trim_start().starts_with("pragma ") || l.trim().is_empty())
        .map(|l| format!("{l}\n"))
        .collect();
    let rest: String = source
        .lines()
        .skip(pragmas.lines().count())
        .map(|l| format!("{l}\n"))
        .collect();
    BodyFragment::PolydatSource(format!("{pragmas}{declarations}{rest}"))
}

#[cfg(test)]
mod inferred_input_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use polydat::kernel::subcontext::BodyFragment;

    fn source(body: BodyFragment) -> String {
        match body {
            BodyFragment::PolydatSource(s) => s,
            _ => panic!("expected source"),
        }
    }

    #[test]
    fn the_parents_coordinates_are_declared_after_any_pragmas() {
        let parent = ScopeKernel::compile("input turn: u64\nx := 1\n").expect("parent");
        let body = BodyFragment::PolydatSource("pragma strict\ny := turn\n".into());
        assert_eq!(
            source(declare_chain_coordinates(parent.kernel(), body)),
            "pragma strict\ninput turn: u64\ny := turn\n"
        );
    }

    #[test]
    fn a_scope_whose_body_reads_no_coordinate_still_has_its_parents() {
        let root = ScopeKernel::compile("input turn: u64\nx := 1\n").expect("root");
        let middle = ScopeKernel::synthesize_under(
            &root,
            SourceMatter::source("middle", "extern x: u64\n", Default::default()),
        )
        .expect("middle");
        assert_eq!(middle.kernel().coord_count(), 1);
        // So the scope beneath it reads the coordinate by name, and a
        // name nothing declares is refused there, not taken as another.
        let leaf = ScopeKernel::synthesize_under(
            &middle,
            SourceMatter::source("leaf", "y := turn + 1\n", Default::default()),
        )
        .expect("leaf");
        assert_eq!(leaf.kernel().input_names()[..1], ["turn".to_string()]);
        let misspelt = ScopeKernel::synthesize_under(
            &middle,
            SourceMatter::source("leaf", "y := turnn + 1\n", Default::default()),
        );
        let refused = misspelt.expect_err("a name nothing declares");
        assert!(refused.contains("turnn"), "{refused}");
    }

    #[test]
    fn a_binding_is_taken_from_the_nearest_scope_that_binds_it() {
        let nothing = std::collections::HashSet::new();
        let root = ScopeKernel::compile("input turn: u64\nm := turn * 2\n").expect("root");
        // A scope between has the name only as one it inherits.
        let middle = ScopeKernel::synthesize_under(
            &root,
            SourceMatter::source("middle", "extern m: u64\n", Default::default())
                .inherited(vec!["m".to_string()]),
        )
        .expect("middle");
        assert!(
            middle
                .program()
                .local_inclusion_chain("m", &nothing)
                .is_empty()
        );
        assert_eq!(middle.inclusion_chain("m", &nothing).len(), 1);
        // Another instance of the scope reads the same scopes around it.
        assert_eq!(middle.fork().inclusion_chain("m", &nothing).len(), 1);
        // A scope that declares the name itself shadows the binding.
        let shadowing = ScopeKernel::synthesize_under(
            &root,
            SourceMatter::source("shadowing", "extern m: u64\n", Default::default()),
        )
        .expect("shadowing");
        assert!(shadowing.inclusion_chain("m", &nothing).is_empty());
    }

    #[test]
    fn a_body_that_declares_its_inputs_is_left_alone() {
        let parent = ScopeKernel::compile("input turn: u64\nx := 1\n").expect("parent");
        let own = "input n: u64\ny := n\n";
        let body = BodyFragment::PolydatSource(own.into());
        assert_eq!(
            source(declare_chain_coordinates(parent.kernel(), body)),
            own
        );
    }
}
