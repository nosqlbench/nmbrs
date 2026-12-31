// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A CQL statement's text, from the workload's template.
//!
//! Every engine composes a prepared statement the same way: a
//! placeholder that holds one value for the whole phase activation is
//! written into the text, and one that varies by cycle becomes a `?`
//! marker whose name is remembered in marker order.
//! [`resolve_structural_and_mark_remaining`] is that walk, and
//! [`structural_value`] is the rule for which placeholders are which.

/// SRD-68 Push 5c — walk a CQL statement text and resolve every
/// `{name}` placeholder, classifying each into one of two buckets:
///
/// - **Structural** — `lookup(name)` returns `Some(v)` against the
///   dispenser's canonical kernel at construction time. The value
///   is stable for the duration of a phase activation (workload
///   param, iter var, cascaded extern) and CAN'T be a `?` marker
///   in CQL's prepared-statement grammar (table names, keyspace,
///   option values). Substitute the value as text inline.
///
/// - **Per-cycle** — `lookup(name)` returns `None`. The name is
///   either an output binding (phase `bindings:` LHS, `result:`
///   LHS) that varies per cycle, or a coordinate / capture port.
///   Replace with `?`; remember the name in `bind_names` in
///   declaration order so the dispenser can pull the value via
///   `wires.get(name)` at cycle time.
///
/// The text is divided by `nmbrs_workload::op_text::pieces`, and this
/// is the reader that produces the statement: `\{` and `\}` are
/// written as the brace alone; a brace that opens a quoted map is
/// literal, and a placeholder inside the map is resolved;
/// inline-expression `{{...}}` and qualifier-prefixed `{bind:name}`
/// shapes pass through unchanged.
///
/// Fails on a bind point whose `:<type>` suffix names a type that
/// cannot be asserted (`split_lvalue_spec`).
pub fn resolve_structural_and_mark_remaining<F>(
    template: &str,
    mut lookup: F,
) -> Result<(String, Vec<String>), String>
where
    F: FnMut(&str) -> Option<polydat::ast::Value>,
{
    use nmbrs_workload::op_text::Piece;

    let pieces = nmbrs_workload::op_text::pieces(template);
    let mut out = String::with_capacity(template.len());
    let mut bind_names: Vec<String> = Vec::new();
    // True when a `?` marker took the place of a quoted placeholder
    // and the closing quote, which opens the next piece, is dropped.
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
        // Strip a lvalue-spec suffix (`:*` or `:<polydat-type>`)
        // from the body BEFORE deciding qualifier vs bare-name.
        // The suffix is metadata for the binder verifier, not
        // part of the wire name; treating it as part of the body
        // would either misclassify as qualifier-prefixed (wrong)
        // or leave the suffix in the prepared statement text
        // (also wrong — the cluster would reject it). The bare
        // name carries through; the spec is recovered separately
        // at binder-construction time via `extract_bind_points`.
        let (body, _spec) = nmbrs_workload::bindpoints::split_lvalue_spec(body)?;
        // Qualifier-prefixed (`{bind:name}`, etc.) and non-bare
        // identifiers pass through verbatim — same discipline as
        // `nmbrs_runtime::wires::substitute_via_wires`.
        if body.contains(':')
            || !body
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !body.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push('{');
            out.push_str(body);
            out.push('}');
            continue;
        }
        // Bare identifier — try construction-time lookup. Some →
        // structural inline; None → per-cycle `?` marker.
        match lookup(body) {
            Some(v) => {
                // Structural: substitute the value as text. If
                // the workload-author wrote `'{name}'` with
                // surrounding quotes (the typical CQL pattern for
                // string-typed values), the substituted display
                // form lands inside those quotes.
                out.push_str(&v.to_display_string());
            }
            None => {
                // Per-cycle binding becomes a `?` marker. If the
                // workload wrapped this placeholder in matching
                // quotes (`'{name}'`), strip them — CQL `?`
                // markers stand in place of the entire quoted
                // string literal, never inside quotes.
                let next_after = match pieces.get(index + 1) {
                    Some(Piece::Text(text)) => text.chars().next(),
                    _ => None,
                };
                let last_emitted = out.chars().last();
                if matches!(
                    (last_emitted, next_after),
                    (Some('\''), Some('\'')) | (Some('"'), Some('"'))
                ) {
                    out.pop();
                    drop_quote = true;
                }
                out.push('?');
                bind_names.push(body.to_string());
            }
        }
    }
    Ok((out, bind_names))
}

/// The value a statement placeholder has for the whole phase
/// activation, or `None` when it varies by cycle and must be bound.
///
/// A scope lookup answers for a coordinate too, with the position the
/// kernel happens to be at when the statement is built. A coordinate
/// is the cycle's own input (a cursor's ordinal, a scope's input), so it is never
/// structural: writing its construction-time value into the statement
/// text would send every cycle the same row.
pub fn structural_value(kernel: &dyn polydat::Kernel, name: &str) -> Option<polydat::ast::Value> {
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

#[cfg(test)]
mod tests {
    use super::{resolve_structural_and_mark_remaining, structural_value};

    /// A statement's text: a phase constant is written in, a
    /// per-cycle name becomes a marker (taking its quotes with it),
    /// a map's braces and an escaped brace are literal.
    #[test]
    fn a_statement_is_composed_from_its_pieces() {
        let lookup = |name: &str| (name == "table").then(|| polydat::ast::Value::Str("t1".into()));
        let (text, names) = resolve_structural_and_mark_remaining(
            r"INSERT INTO {table} (id, tag, note) VALUES ({id}, '{tag}', 'a\{b\}') \
              USING opts = {'k': '{table}'}",
            lookup,
        )
        .unwrap();
        assert_eq!(
            text,
            r"INSERT INTO t1 (id, tag, note) VALUES (?, ?, 'a{b}') \
              USING opts = {'k': 't1'}"
        );
        assert_eq!(names, vec!["id", "tag"]);
    }

    /// The interpreter kernel of `source` under default compile options.
    fn interpreter_kernel(
        source: &str,
    ) -> Result<polydat::kernel::PolydatKernel, polydat::KernelError> {
        polydat::dsl::compile_interpreter(source, &polydat::dsl::CompileOptions::default())
    }

    /// A phase constant is written into the statement; a coordinate
    /// is the cycle's own input and is bound, whatever position the
    /// kernel is at when the statement is built.
    #[test]
    fn a_coordinate_is_never_structural() {
        let program = interpreter_kernel(
            "input row: u64\n\
             extern table: str = \"t\"\n\
             id := row\n",
        )
        .expect("compiles")
        .program()
        .clone();
        let mut kernel = polydat::KernelProgram::create_kernel(program);
        kernel.put_coordinates(&[7]);
        assert_eq!(structural_value(&*kernel, "row"), None);
        assert!(structural_value(&*kernel, "table").is_some());
    }
}
