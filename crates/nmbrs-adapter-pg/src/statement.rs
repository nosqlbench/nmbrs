// SPDX-License-Identifier: Apache-2.0

//! A statement's text, from the workload's template.
//!
//! The rules follow the CQL adapter's (`nmbrs-adapter-cql`,
//! `common::statement_text`; SRD-50 §"Statement text"), which an adapter
//! may not depend on (SRD-05 D4):
//!
//! - **Structural.** A placeholder that holds one value for the whole
//!   phase activation (a param, an iteration variable, a constant) is
//!   written into the text. SQL takes no parameter for a table name, a
//!   column list or a `LIMIT` written into a statement's shape.
//! - **Per cycle.** Any other placeholder becomes a parameter marker
//!   (`$1`, `$2`, …). A name used twice is one parameter. A quoted
//!   placeholder (`'{id}'`) loses its quotes, since a marker stands for
//!   the whole literal.
//!
//! A coordinate (a cursor, `cycle`) is never structural.

use polydat::ast::Value;

/// The statement text with per-cycle placeholders turned into `$n`
/// markers, and the wire name of each marker in marker order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkedStatement {
    pub text: String,
    pub bind_names: Vec<String>,
}

/// Compose a statement: write structural values in, turn the rest
/// into `$n` markers. `lookup` answers a name's phase-constant value.
///
/// Fails on a bind point whose `:<type>` suffix names a type that
/// cannot be asserted.
pub fn mark_parameters<F>(template: &str, mut lookup: F) -> Result<MarkedStatement, String>
where
    F: FnMut(&str) -> Option<Value>,
{
    use nmbrs_workload::op_text::Piece;

    let pieces = nmbrs_workload::op_text::pieces(template);
    let mut out = String::with_capacity(template.len());
    let mut bind_names: Vec<String> = Vec::new();
    // True when a marker took the place of a quoted placeholder and the
    // closing quote, which opens the next piece, is dropped.
    let mut drop_quote = false;
    for (index, piece) in pieces.iter().enumerate() {
        let body = match *piece {
            Piece::Text(text) => {
                out.push_str(if std::mem::take(&mut drop_quote) {
                    &text[1..]
                } else {
                    text
                });
                continue;
            }
            Piece::Brace(brace) => {
                out.push(brace);
                continue;
            }
            Piece::Inline { raw, .. } => {
                out.push_str(raw);
                continue;
            }
            Piece::Group { body, .. } => body,
        };
        let (body, _spec) = nmbrs_workload::bindpoints::split_lvalue_spec(body)?;
        if !is_bare_name(body) {
            out.push('{');
            out.push_str(body);
            out.push('}');
            continue;
        }
        if let Some(value) = lookup(body) {
            out.push_str(&value.to_display_string());
            continue;
        }
        let next_after = match pieces.get(index + 1) {
            Some(Piece::Text(text)) => text.chars().next(),
            _ => None,
        };
        if matches!(
            (out.chars().last(), next_after),
            (Some('\''), Some('\'')) | (Some('"'), Some('"'))
        ) {
            out.pop();
            drop_quote = true;
        }
        let position = match bind_names.iter().position(|name| name == body) {
            Some(position) => position,
            None => {
                bind_names.push(body.to_string());
                bind_names.len() - 1
            }
        };
        out.push('$');
        out.push_str(&(position + 1).to_string());
    }
    Ok(MarkedStatement {
        text: out,
        bind_names,
    })
}

/// True for a placeholder body that names one wire: an identifier.
fn is_bare_name(body: &str) -> bool {
    body.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The value a placeholder has for the whole phase activation, or
/// `None` when it varies by cycle and must be bound.
///
/// A scope lookup answers for a coordinate too, with the position the
/// kernel happens to be at when the statement is built. A coordinate is
/// the cycle's own input, so it is never structural.
pub fn structural_value(kernel: &dyn polydat::Kernel, name: &str) -> Option<Value> {
    use nmbrs_runtime::adapter::Lookup as _;
    let coordinates = kernel.coord_count();
    if kernel
        .input_names()
        .iter()
        .take(coordinates)
        .any(|coordinate| coordinate == name)
    {
        return None;
    }
    nmbrs_runtime::adapter::KernelLookup::new(kernel).lookup(name)
}

/// Refuse a batched op that binds a per-cycle value its own kernel does
/// not compute from its coordinate (AGENTS.md §"What this means in
/// nmbrs"; the CQL adapter's `common::batch_rows`).
///
/// A batch reads each row by moving its own kernel's cursor. A value an
/// enclosing scope supplies through a cell is not recomputed by that
/// move, so every row of the batch would carry the same value.
pub fn require_rows_follow_the_cursor(
    op: &str,
    kernel: &dyn polydat::Kernel,
    bind_names: &[String],
) -> Result<(), String> {
    let inputs = kernel.input_names();
    let coordinates = kernel.coord_count();
    let advice = "A batched op reads each row by moving its own cursor, so its per-cycle \
                  values must be made in the scope it runs in: bind them at the phase and give \
                  the op no `bindings:`, `result:` or `evaluations:` of its own";
    for name in bind_names {
        let Some(index) = inputs.iter().position(|input| input == name) else {
            continue;
        };
        if index >= coordinates && kernel.input_is_cell_bound(name) == Some(true) {
            return Err(format!(
                "op '{op}': `{name}` reaches this batched op from its phase one cycle at a \
                 time, so every row of a batch would carry the same value. {advice}"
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
    use super::*;
    use polydat::dsl::compile_interpreter;

    #[test]
    fn constants_are_written_in_and_the_rest_become_numbered_markers() {
        let lookup = |name: &str| (name == "table").then(|| Value::Str("hits".into()));
        let marked = mark_parameters(
            r"SELECT a FROM {table} WHERE k = {id} AND tag = '{tag}' AND k2 = {id} AND j = '\{x\}'",
            lookup,
        )
        .unwrap();
        assert_eq!(
            marked.text,
            "SELECT a FROM hits WHERE k = $1 AND tag = $2 AND k2 = $1 AND j = '{x}'"
        );
        assert_eq!(marked.bind_names, vec!["id", "tag"]);
    }

    #[test]
    fn a_type_assertion_is_not_part_of_the_name() {
        let marked = mark_parameters("SELECT {id:i64}, {v:*}", |_| None).unwrap();
        assert_eq!(marked.text, "SELECT $1, $2");
        assert_eq!(marked.bind_names, vec!["id", "v"]);
    }

    #[test]
    fn a_coordinate_is_never_structural() {
        let program = compile_interpreter(
            "input row: u64\n\
             extern table: str = \"t\"\n\
             id := row\n",
            &Default::default(),
        )
        .expect("compiles")
        .program()
        .clone();
        let mut kernel = polydat::KernelProgram::create_kernel(program);
        kernel.put_coordinates(&[7]);
        assert_eq!(structural_value(&*kernel, "row"), None);
        assert!(structural_value(&*kernel, "table").is_some());
    }

    #[test]
    fn a_batch_over_a_kernel_that_computes_its_rows_is_accepted() {
        let program = compile_interpreter(
            "input row: u64\n\
             id := row + 1\n",
            &Default::default(),
        )
        .expect("compiles")
        .program()
        .clone();
        let kernel = polydat::KernelProgram::create_kernel(program);
        require_rows_follow_the_cursor("load", &*kernel, &["id".to_string()])
            .expect("rows follow the cursor");
    }

    #[test]
    fn a_batch_of_values_its_phase_supplies_per_cycle_is_refused() {
        let phase = compile_interpreter("input row: u64\nid := row + 1\n", &Default::default())
            .expect("the phase compiles")
            .program()
            .clone();
        let phase = polydat::KernelProgram::create_kernel(phase);
        let op = compile_interpreter("extern id: u64\ndoubled := id * 2\n", &Default::default())
            .expect("the op compiles")
            .program()
            .clone();
        let op = polydat::kernel::bind_under(&*phase, op, &[]).expect("binds under the phase");
        let err = require_rows_follow_the_cursor("load", &*op, &["id".to_string()]).unwrap_err();
        assert!(err.contains("op 'load'"), "{err}");
    }
}
