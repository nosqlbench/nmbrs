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
/// Honours the same brace-discipline as
/// `nmbrs_workload::bindpoints::extract_bind_points`: `{` followed
/// by `'`/`"` is a CQL map-literal opener (emit the brace,
/// continue scanning so nested `{name}` placeholders inside still
/// resolve); depth-tracking finds the true matching `}`;
/// inline-expression `{{...}}` and qualifier-prefixed
/// `{bind:name}` shapes pass through unchanged.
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
    let chars: Vec<char> = template.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(template.len());
    let mut bind_names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < n {
        // `\{` / `\}` — pass through, two chars.
        if chars[i] == '\\' && i + 1 < n && (chars[i + 1] == '{' || chars[i + 1] == '}') {
            out.push(chars[i]);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        // `{{ ... }}` — inline-expression form, pass through.
        if i + 1 < n && chars[i] == '{' && chars[i + 1] == '{' {
            let start = i;
            let mut j = i + 2;
            while j + 1 < n && !(chars[j] == '}' && chars[j + 1] == '}') {
                j += 1;
            }
            let end = (j + 2).min(n);
            out.extend(&chars[start..end]);
            i = end;
            continue;
        }
        if chars[i] != '{' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // CQL map / JSON object literal: `{` followed by `'`/`"`.
        // Emit just the `{` and continue scanning so any nested
        // `{name}` placeholders inside still resolve.
        if i + 1 < n && (chars[i + 1] == '\'' || chars[i + 1] == '"') {
            out.push('{');
            i += 1;
            continue;
        }
        let body_start = i + 1;
        let mut j = body_start;
        let mut depth: u32 = 1;
        while j < n {
            if chars[j] == '{' {
                depth += 1;
            }
            if chars[j] == '}' {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            j += 1;
        }
        if j >= n {
            out.push('{');
            i += 1;
            continue;
        }
        let body: String = chars[body_start..j].iter().collect();
        let body = body.trim();
        let after = j + 1;
        if body.is_empty() {
            out.push('{');
            out.push('}');
            i = after;
            continue;
        }
        // Strip a lvalue-spec suffix (`:*` or `:<polydat-type>`)
        // from the body BEFORE deciding qualifier vs bare-name.
        // The suffix is metadata for the binder verifier, not
        // part of the wire name; treating it as part of the body
        // would either misclassify as qualifier-prefixed (wrong)
        // or leave the suffix in the prepared statement text
        // (also wrong — the cluster would reject it). The bare
        // name carries through; the spec is recovered separately
        // at binder-construction time via `extract_bind_points`.
        let (body_bare, _spec) = nmbrs_workload::bindpoints::split_lvalue_spec(body)?;
        // Qualifier-prefixed (`{bind:name}`, etc.) and non-bare
        // identifiers pass through verbatim — same discipline as
        // `nmbrs_runtime::wires::substitute_via_wires`.
        if body_bare.contains(':')
            || !body_bare
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !body_bare
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push('{');
            out.push_str(body_bare);
            out.push('}');
            i = after;
            continue;
        }
        // Re-bind `body` to the bare form for the lookup/marker
        // logic below — the original `body` variable shadowed
        // here so the rest of the function works on the stripped
        // name uniformly.
        let body = body_bare;
        // Bare identifier — try construction-time lookup. Some →
        // structural inline; None → per-cycle `?` marker.
        match lookup(body) {
            Some(v) => {
                // Structural: substitute the value as text. If
                // the workload-author wrote `'{name}'` with
                // surrounding quotes (the typical CQL pattern for
                // string-typed values), the substituted display
                // form lands inside those quotes — same shape as
                // the legacy text-mutation pass.
                out.push_str(&v.to_display_string());
            }
            None => {
                // Per-cycle binding becomes a `?` marker. If the
                // workload wrapped this placeholder in matching
                // quotes (`'{name}'`), strip them — CQL `?`
                // markers stand in place of the entire quoted
                // string literal, never inside quotes. Mirrors
                // the legacy `replace_bind_points_with_markers`
                // quoted-form-first heuristic.
                let next_after = chars.get(after).copied();
                let last_emitted = out.chars().last();
                let strip_quotes = matches!(
                    (last_emitted, next_after),
                    (Some('\''), Some('\'')) | (Some('"'), Some('"'))
                );
                if strip_quotes {
                    out.pop();
                    out.push('?');
                    bind_names.push(body.to_string());
                    i = after + 1;
                    continue;
                }
                out.push('?');
                bind_names.push(body.to_string());
            }
        }
        i = after;
    }
    Ok((out, bind_names))
}

/// The value a statement placeholder has for the whole phase
/// activation, or `None` when it varies by cycle and must be bound.
///
/// A scope lookup answers for a coordinate too, with the position the
/// kernel happens to be at when the statement is built. A coordinate
/// is the cycle's own input (a cursor, `cycle`), so it is never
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
    use super::structural_value;
    use polydat::dsl::compile::compile_polydat_interpreter;

    /// A phase constant is written into the statement; a coordinate
    /// is the cycle's own input and is bound, whatever position the
    /// kernel is at when the statement is built.
    #[test]
    fn a_coordinate_is_never_structural() {
        let program = compile_polydat_interpreter(
            "input row: u64\n\
             extern table: str = \"t\"\n\
             id := row\n",
        )
        .expect("compiles")
        .into_program();
        let mut kernel = polydat::KernelProgram::create_kernel(program);
        kernel.set_inputs(&[7]);
        assert_eq!(structural_value(&*kernel, "row"), None);
        assert!(structural_value(&*kernel, "table").is_some());
    }
}
