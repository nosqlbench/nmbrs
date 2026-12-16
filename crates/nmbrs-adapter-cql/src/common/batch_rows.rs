// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a batched op's rows come from.
//!
//! A batch dispenser reads one stanza of rows by moving its own
//! kernel from row to row and pulling the op's bind points at each
//! (SRD-68: a batch is an iteration container). Moving to a row sets
//! the kernel's coordinate, when it has one, and writes the row's
//! cursor ordinals into the kernel's own ordinal inputs (SRD 22, C5).
//! That reads a different row each time only for values the kernel
//! computes itself from its coordinate or from such an ordinal.
//!
//! An op with a scope of its own (one that declares `bindings:`,
//! `result:` or `evaluations:`) sits below its phase's scope, and a
//! per-cycle value the phase computes reaches it through a cell that
//! holds whatever the phase last computed. Moving the op's kernel
//! does not recompute it, so every row of the stanza would bind the
//! stanza's first value. [`require_rows_follow_the_cursor`] refuses
//! that at dispenser construction instead of loading repeated rows.

use super::statement_text::structural_value;

/// Refuse a batched op that binds a per-cycle value its own kernel
/// does not compute from its own row position.
///
/// Checked directly: a kernel with neither a coordinate nor a cursor
/// ordinal of its own, and a bind point that is an input an enclosing
/// scope fills per cycle.
// TODO(SRD-68): a bind point this kernel computes FROM such an input
// is not traced here; the kernel reports an output's sources only for
// dataset values. Extend this when polydat reports the inputs any
// output depends on.
pub fn require_rows_follow_the_cursor(
    op: &str,
    kernel: &dyn polydat::Kernel,
    bind_names: &[String],
) -> Result<(), String> {
    let inputs = kernel.input_names();
    let coordinates = kernel.coord_count();
    let advice = "A batched op reads each row by moving its own cursor, so its per-cycle \
                  values must be made in the scope it runs in: bind them at the phase and give \
                  the op no `bindings:`, `result:` or `evaluations:` of its own, or remove \
                  `batch:` / `max_batch_size:`";
    for name in bind_names {
        if structural_value(kernel, name).is_some() && !inputs.contains(name) {
            continue;
        }
        let Some(index) = inputs.iter().position(|input| input == name) else {
            continue;
        };
        if index >= coordinates && kernel.input_is_cell_bound(name) == Some(true) {
            return Err(format!(
                "op '{op}': `{name}` reaches this batched op from its phase one cycle at a \
                 time, so every row of a batch would bind the same value. {advice}"
            ));
        }
    }
    let follows_a_cursor = nmbrs_runtime::cursor_sources::has_ordinal_input(kernel);
    if coordinates == 0 && !follows_a_cursor && !bind_names.is_empty() {
        return Err(format!(
            "op '{op}': this batched op's scope has no cursor of its own to move from row \
             to row. {advice}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::require_rows_follow_the_cursor;
    use nmbrs_runtime::scope_kernel::{ScopeKernel, SourceMatter};

    /// The interpreter kernel of `source` under default compile options.
    fn interpreter_kernel(
        source: &str,
    ) -> Result<polydat::kernel::PolydatKernel, polydat::KernelError> {
        polydat::dsl::compile_interpreter(source, &polydat::dsl::CompileOptions::default())
    }

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// A phase kernel computes its rows from its own cursor: a batch
    /// over it reads a different row at each position.
    #[test]
    fn a_kernel_that_computes_its_rows_is_accepted() {
        let program = interpreter_kernel(
            "input row: u64\n\
             extern table: str = \"t\"\n\
             id := row + 1\n",
        )
        .expect("compiles")
        .program()
        .clone();
        let kernel = polydat::KernelProgram::create_kernel(program);
        require_rows_follow_the_cursor("insert", &*kernel, &names(&["id", "row"]))
            .expect("rows follow the cursor");
    }

    /// A phase scope that walks its rows through a `cursor` has no
    /// coordinate: its row position is the cursor's ordinal, which a
    /// batch writes per row. Its bind points follow the cursor.
    #[test]
    fn a_phase_that_reads_its_rows_through_a_cursor_is_accepted() {
        let phase = cursor_phase();
        assert_eq!(phase.kernel().coord_count(), 0, "a cursor is no coordinate");
        require_rows_follow_the_cursor("insert", phase.kernel(), &names(&["id"]))
            .expect("rows follow the cursor");
    }

    /// An op scope that reads the phase's cursor holds the ordinal
    /// input itself, so what it computes from it follows the row.
    #[test]
    fn an_op_scope_that_reads_the_phase_cursor_is_accepted() {
        let phase = cursor_phase();
        let op = ScopeKernel::synthesize_under(
            &phase,
            SourceMatter::source("op", "doubled := row.ordinal * 2\n", Default::default()),
        )
        .expect("the op builds");
        require_rows_follow_the_cursor("insert", op.kernel(), &names(&["doubled"]))
            .expect("rows follow the cursor");
    }

    /// An op scope under a cursor phase that binds a value the phase
    /// computes is refused, as it is under a coordinate phase: by the
    /// value's name when it is an input of the op's scope, and for
    /// having no row position when the op's scope has no input at all.
    #[test]
    fn a_phase_value_under_a_cursor_phase_is_refused() {
        let phase = cursor_phase();
        let reads_it = ScopeKernel::synthesize_under(
            &phase,
            SourceMatter::source("op", "doubled := id * 2\n", Default::default()),
        )
        .expect("the op builds");
        let err = require_rows_follow_the_cursor("insert", reads_it.kernel(), &names(&["id"]))
            .unwrap_err();
        assert!(
            err.contains("`id` reaches this batched op from its phase"),
            "{err}"
        );
        let err = require_rows_follow_the_cursor("insert", reads_it.kernel(), &names(&["doubled"]))
            .unwrap_err();
        assert!(err.contains("no cursor of its own"), "{err}");
    }

    /// A phase scope over `cursor row`, with `id` computed from it.
    fn cursor_phase() -> ScopeKernel {
        let root = ScopeKernel::compile("extern table: str = \"t\"\n").expect("the root compiles");
        ScopeKernel::synthesize_under(
            &root,
            SourceMatter::source(
                "phase",
                "cursor row = range(0, 10)\nid := row.ordinal + 1\n",
                Default::default(),
            ),
        )
        .expect("the phase builds")
    }

    /// An op scope bound under its phase receives the phase's
    /// per-cycle values through cells. A batch there would repeat one
    /// row, and is refused naming the value.
    #[test]
    fn a_value_supplied_by_the_phase_per_cycle_is_refused() {
        let phase = interpreter_kernel(
            "input row: u64\n\
             id := row + 1\n",
        )
        .expect("the phase compiles")
        .program()
        .clone();
        let phase = polydat::KernelProgram::create_kernel(phase);
        let op = interpreter_kernel(
            "extern id: u64\n\
             doubled := id * 2\n",
        )
        .expect("the op compiles")
        .program()
        .clone();
        let op = polydat::kernel::bind_under(&*phase, op, &[]).expect("binds under the phase");
        let err = require_rows_follow_the_cursor("insert", &*op, &names(&["id"])).unwrap_err();
        assert!(err.contains("op 'insert'"), "{err}");
        assert!(
            err.contains("`id` reaches this batched op from its phase")
                || err.contains("no cursor of its own"),
            "{err}"
        );
    }
}
