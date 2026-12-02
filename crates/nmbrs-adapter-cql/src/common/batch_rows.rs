// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a batched op's rows come from.
//!
//! A batch dispenser reads one stanza of rows by moving its own
//! kernel's coordinate from row to row and pulling the op's bind
//! points at each (SRD-68: a batch is an iteration container). That
//! reads a different row each time only for values the kernel
//! computes itself from its coordinate.
//!
//! An op with a scope of its own (one that declares `bindings:`,
//! `result:` or `evaluations:`) sits below its phase's scope, and a
//! per-cycle value the phase computes reaches it through a cell that
//! holds whatever the phase last computed. Moving the op's coordinate
//! does not recompute it, so every row of the stanza would bind the
//! stanza's first value. [`require_rows_follow_the_cursor`] refuses
//! that at dispenser construction instead of loading repeated rows.

use super::statement_text::structural_value;

/// Refuse a batched op that binds a per-cycle value its own kernel
/// does not compute from its coordinate.
///
/// Checked directly: a kernel with no coordinate of its own, and a
/// bind point that is an input an enclosing scope fills per cycle.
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
        if index >= coordinates && kernel.input_is_cell_bound(index) {
            return Err(format!(
                "op '{op}': `{name}` reaches this batched op from its phase one cycle at a \
                 time, so every row of a batch would bind the same value. {advice}"
            ));
        }
    }
    if coordinates == 0 && !bind_names.is_empty() {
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
    use polydat::dsl::compile::compile_polydat_interpreter;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// A phase kernel computes its rows from its own cursor: a batch
    /// over it reads a different row at each position.
    #[test]
    fn a_kernel_that_computes_its_rows_is_accepted() {
        let program = compile_polydat_interpreter(
            "input row: u64\n\
             extern table: str = \"t\"\n\
             id := row + 1\n",
        )
        .expect("compiles")
        .into_program();
        let kernel = polydat::KernelProgram::create_kernel(program);
        require_rows_follow_the_cursor("insert", &*kernel, &names(&["id", "row"]))
            .expect("rows follow the cursor");
    }

    /// An op scope bound under its phase receives the phase's
    /// per-cycle values through cells. A batch there would repeat one
    /// row, and is refused naming the value.
    #[test]
    fn a_value_supplied_by_the_phase_per_cycle_is_refused() {
        let phase = compile_polydat_interpreter(
            "input row: u64\n\
             id := row + 1\n",
        )
        .expect("the phase compiles")
        .into_program();
        let phase = polydat::KernelProgram::create_kernel(phase);
        let op = compile_polydat_interpreter(
            "extern id: u64\n\
             doubled := id * 2\n",
        )
        .expect("the op compiles")
        .into_program();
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
