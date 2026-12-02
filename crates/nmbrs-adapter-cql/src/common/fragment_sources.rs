// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Which forms a fragment wire can carry, read from the op's program
//! before any cycle (SRD-115 §4.4).
//!
//! An op prepares statements for exactly one set of forms per fragment
//! bind point, so the wire at that point must depend on exactly one
//! `forms` value. polydat reports what an output can depend on from
//! the program's wiring, conservatively: a wire that could carry
//! values of two inventories reports both, and is refused here.

use polydat::Kernel;
use polydat::ast::{PortType, Value};
use polydat::kernel::interp::{KernelLookup, Lookup as _};

use super::fragment_plan::Inventory;

/// Whether `name` is declared a `fragment` wire in `kernel`'s program.
pub fn is_fragment(kernel: &dyn Kernel, name: &str) -> bool {
    kernel
        .output_type(name)
        .or_else(|| kernel.input_port_type(name))
        == Some(PortType::Fragment)
}

/// The inventory behind each fragment wire in `wires`.
///
/// A forms value reaches a scope as a constant: declared there, or
/// copied in from the scope above when the kernel was bound. A
/// fragment made from it in this scope therefore has its inventory
/// here to read. A fragment that itself arrives from the scope above
/// is a per-cycle value and has none.
///
/// Refused, naming the wire: a wire that depends on no `forms` value,
/// on more than one, or on forms computed from something that is not
/// constant; a fragment supplied by an enclosing scope, with what to
/// write instead; and a forms input that is not a constant above.
pub fn inventories(
    kernel: &dyn Kernel,
    wires: &[String],
) -> Result<Vec<(String, Inventory)>, String> {
    wires
        .iter()
        .map(|wire| Ok((wire.clone(), inventory(kernel, wire)?)))
        .collect()
}

fn inventory(kernel: &dyn Kernel, wire: &str) -> Result<Inventory, String> {
    let sources = kernel
        .dataset_sources(wire)
        .ok_or_else(|| format!("fragment `{wire}`: the program has no such output"))?;
    if !sources.computed.is_empty() {
        return Err(format!(
            "fragment `{wire}`: its forms are computed from something that is not constant \
             ({}), so they cannot be known before the first cycle; give the forms node a \
             constant source",
            sources.computed.join(", ")
        ));
    }
    let mut found: Vec<Inventory> = sources.constants.iter().filter_map(Inventory::of).collect();
    for input in &sources.inputs {
        // An enclosing scope supplies this input. What it is is its
        // declared type. A `forms` input is a constant of the scope
        // above, copied into this kernel when it was bound, so it is
        // here to read before any cycle. A `fragment` input is a
        // per-cycle value with nothing behind it yet, and says nothing
        // of the forms it will carry.
        match kernel.input_port_type(input) {
            Some(PortType::Forms) => {}
            Some(PortType::Fragment) => {
                return Err(format!(
                    "fragment `{wire}`: it arrives in this op's scope from the phase's \
                     bindings (`{input}`), as a per-cycle value, so the forms it can carry \
                     are not known here. An op with `bindings:`, `result:` or \
                     `evaluations:` has a scope of its own: make the fragment in the op's \
                     own `bindings:`, from the forms constant (`predicate_at(forms, q)` \
                     for a predicate, `record_at(forms, row)` for a record)"
                ));
            }
            other => {
                return Err(format!(
                    "fragment `{wire}`: it depends on the input `{input}`, which is declared \
                     {} and is not a forms value",
                    other.map_or("with no type", |t| t.to_keyword())
                ));
            }
        }
        match KernelLookup::new(kernel).lookup(input) {
            Some(Value::Dataset(value)) => match Inventory::of(&value) {
                Some(inventory) => found.push(inventory),
                None => {
                    return Err(format!(
                        "fragment `{wire}`: the forms input `{input}` holds a {}",
                        Value::Dataset(value).type_name()
                    ));
                }
            },
            _ => {
                return Err(format!(
                    "fragment `{wire}`: its forms arrive as `{input}` from an enclosing scope, \
                     where they are not a constant"
                ));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("fragment `{wire}`: it depends on no forms value")),
        n => Err(format!(
            "fragment `{wire}`: it can carry values of {n} different forms values; a bind \
             point takes the forms of one facet"
        )),
    }
}
