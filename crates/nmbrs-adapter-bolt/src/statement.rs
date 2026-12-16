// SPDX-License-Identifier: Apache-2.0

//! A Cypher statement from an op's `cypher:` text, and the plan for
//! binding its parameters.
//!
//! A `{name}` placeholder is one of two things, decided against the
//! kernel the op is bound against when the op is mapped:
//!
//! - **structural**: the name holds one value for the whole phase (a
//!   workload param, a `const`). Its value is written into the text,
//!   as a label or a relationship type must be, since Cypher takes no
//!   parameter there.
//! - **per-cycle**: anything else. It becomes the Cypher parameter
//!   `$name`, and each cycle's value is sent typed in RUN's parameter
//!   map. Quotes written around it (`'{name}'`) are dropped, since a
//!   parameter stands for the whole literal.
//!
//! A name used more than once is one parameter. Cypher's own map
//! braces must be written `\{` and `\}` in the op text (the rule every
//! nmbrs op field follows); Cypher's `$name` parameters may also be
//! written directly, but then nothing binds them.
//!
//! Each parameter's PackStream type is planned from the wire's port
//! type, or from a `{name:<type>}` assertion, and the plan is verified
//! as a named binder against the kernel ([`plan_params`]).

use nmbrs_runtime::adapter::{Binder, BinderSlot, Kernel, PortType};
use nmbrs_workload::bindpoints::{LvalueSpec, split_lvalue_spec};
use nmbrs_workload::op_text::{Piece, pieces};
use polydat::ast::Value;

/// One Cypher parameter of a statement.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamRef {
    pub name: String,
    /// The `{name:<type>}` or `{name:*}` assertion, if written.
    pub spec: Option<LvalueSpec>,
}

/// A statement ready to RUN, with the parameters it takes.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub text: String,
    pub params: Vec<ParamRef>,
}

/// Compose a statement from `template`. `structural` answers a name's
/// phase-constant value, or `None` when it varies by cycle.
pub fn compose(
    template: &str,
    mut structural: impl FnMut(&str) -> Option<Value>,
) -> Result<Statement, String> {
    let pieces = pieces(template);
    let mut text = String::with_capacity(template.len());
    let mut params: Vec<ParamRef> = Vec::new();
    // True when a parameter replaced a quoted placeholder and the
    // closing quote, which opens the next text piece, is dropped.
    let mut drop_quote = false;
    for (index, piece) in pieces.iter().enumerate() {
        let body = match *piece {
            Piece::Text(t) => {
                text.push_str(if std::mem::take(&mut drop_quote) {
                    &t[1..]
                } else {
                    t
                });
                continue;
            }
            Piece::Brace(brace) => {
                text.push(brace);
                continue;
            }
            Piece::Inline { raw, .. } => {
                return Err(format!(
                    "inline expression `{raw}` reached the bolt adapter unrewritten; \
                     bind it to a name in `bindings:` and write `{{name}}`"
                ));
            }
            Piece::Group { body, .. } => body,
        };
        let (name, spec) = split_lvalue_spec(body)?;
        if !is_parameter_name(name) {
            return Err(format!(
                "`{{{body}}}` cannot be a Cypher parameter: a parameter name is a bare \
                 identifier. For a Cypher map literal write `\\{{ … \\}}`"
            ));
        }
        if let Some(value) = structural(name) {
            if spec.is_some() {
                return Err(format!(
                    "`{{{body}}}`: `{name}` is a phase constant and is written into the \
                     statement text, so a type assertion on it binds nothing"
                ));
            }
            text.push_str(&value.to_display_string());
            continue;
        }
        let next = match pieces.get(index + 1) {
            Some(Piece::Text(t)) => t.chars().next(),
            _ => None,
        };
        if matches!(
            (text.chars().last(), next),
            (Some('\''), Some('\'')) | (Some('"'), Some('"'))
        ) {
            text.pop();
            drop_quote = true;
        }
        text.push('$');
        text.push_str(name);
        match params.iter().find(|p| p.name == name) {
            Some(existing) if existing.spec != spec => {
                return Err(format!(
                    "`{name}` is written with two different type assertions; one \
                     parameter has one type"
                ));
            }
            Some(_) => {}
            None => params.push(ParamRef {
                name: name.to_string(),
                spec,
            }),
        }
    }
    Ok(Statement { text, params })
}

fn is_parameter_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A name's phase-constant value, or `None` when it varies by cycle.
///
/// A coordinate (`cycle`, a cursor) is the cycle's own input, so it is
/// never structural, whatever position the kernel holds when the op is
/// mapped.
pub fn structural_value(kernel: &dyn Kernel, name: &str) -> Option<Value> {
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

/// The PackStream type a parameter is sent as, and how a cycle's value
/// becomes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Integer from a signed wire (`i8`..`i64`): exact.
    SignedInt,
    /// Integer from an unsigned wire narrower than 64 bits: exact.
    UnsignedInt,
    /// Integer from a `u64` wire: exact up to `i64::MAX`, a bind error
    /// above it.
    U64Int,
    /// Float from an `f64` wire.
    Float,
    /// Float from an `f32` wire (carried as its bit pattern or widened).
    F32Float,
    Bool,
    String,
    Bytes,
    /// A JSON value as the PackStream value of the same shape.
    Json,
    /// List of floats from a typed float vector.
    FloatList,
    /// List of integers from a typed integer vector.
    IntList,
    /// The value's display text, as a string (the `{name:*}` and
    /// `{name:str}` forms, and adapter-contributed `ext` values).
    Text,
}

/// How each parameter of a statement is bound.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamPlan {
    pub name: String,
    pub encoding: Encoding,
}

/// The encoding a wire of port type `rvalue` is sent as when no
/// assertion is written, with the lvalue it is verified against and
/// whether the adapter's own conversion licenses fusing the two.
fn natural(rvalue: PortType) -> Option<(Encoding, PortType, bool)> {
    use PortType as P;
    Some(match rvalue {
        P::Bool => (Encoding::Bool, P::Bool, false),
        // Every integer is a PackStream Integer (i64). Narrower types
        // widen exactly; a u64 is range-checked when it is bound.
        P::I8 | P::I16 | P::I32 => (Encoding::SignedInt, P::I64, true),
        P::I64 => (Encoding::SignedInt, P::I64, false),
        P::U8 | P::U16 | P::U32 => (Encoding::UnsignedInt, P::I64, true),
        P::U64 => (Encoding::U64Int, P::I64, true),
        P::F64 => (Encoding::Float, P::F64, false),
        P::F32 => (Encoding::F32Float, P::F64, true),
        P::Str => (Encoding::String, P::Str, false),
        P::Bytes => (Encoding::Bytes, P::Bytes, false),
        P::Json => (Encoding::Json, P::Json, false),
        P::VecF32 | P::VecF64 => (Encoding::FloatList, rvalue, false),
        P::VecI8 | P::VecI16 | P::VecI32 | P::VecI64 => (Encoding::IntList, rvalue, false),
        P::Ext => (Encoding::Text, P::Str, true),
        _ => return None,
    })
}

/// The encoding an asserted `{name:<type>}` selects.
fn asserted(lvalue: PortType) -> Option<Encoding> {
    use PortType as P;
    Some(match lvalue {
        P::Bool => Encoding::Bool,
        P::I8 | P::I16 | P::I32 | P::I64 => Encoding::SignedInt,
        P::U8 | P::U16 | P::U32 => Encoding::UnsignedInt,
        P::U64 => Encoding::U64Int,
        P::F64 => Encoding::Float,
        P::F32 => Encoding::F32Float,
        P::Str => Encoding::Text,
        P::Bytes => Encoding::Bytes,
        P::Json => Encoding::Json,
        P::VecF32 | P::VecF64 => Encoding::FloatList,
        P::VecI8 | P::VecI16 | P::VecI32 | P::VecI64 => Encoding::IntList,
        _ => return None,
    })
}

/// Plan every parameter of `statement` and verify the plan, as a named
/// binder on `field`, against `kernel`. Fails on a wire the kernel
/// does not declare, a wire type no PackStream value can carry, and
/// an asserted type the wire does not satisfy.
pub fn plan_params(
    statement: &Statement,
    field: &str,
    kernel: &dyn Kernel,
) -> Result<Vec<ParamPlan>, String> {
    let mut plans = Vec::with_capacity(statement.params.len());
    let mut slots = std::collections::BTreeMap::new();
    for param in &statement.params {
        let rvalue = kernel
            .output_type(&param.name)
            .or_else(|| kernel.input_port_type(&param.name));
        let (encoding, lvalue, allow_fusion) = match (&param.spec, rvalue) {
            (Some(LvalueSpec::Wildcard), _) => (Encoding::Text, PortType::Str, true),
            (Some(LvalueSpec::Explicit(t)), _) => {
                let encoding = asserted(*t).ok_or_else(|| {
                    format!(
                        "`{{{}:{t}}}`: no PackStream value carries a {t}",
                        param.name
                    )
                })?;
                // Any value has display text, so a string assertion
                // licenses the conversion; the rest are checked.
                (encoding, *t, *t == PortType::Str)
            }
            // An undeclared wire: the binder check below names it.
            (None, None) => (Encoding::String, PortType::Str, false),
            (None, Some(rv)) => natural(rv).ok_or_else(|| {
                format!(
                    "`{{{}}}` is a {rv} wire, which no PackStream value carries; bind a \
                     value of another type, or assert one with `{{{}:<type>}}`",
                    param.name, param.name
                )
            })?,
        };
        slots.insert(
            param.name.clone(),
            BinderSlot {
                wire: param.name.clone(),
                lvalue_type: lvalue,
                allow_fusion,
            },
        );
        plans.push(ParamPlan {
            name: param.name.clone(),
            encoding,
        });
    }
    if !slots.is_empty() {
        nmbrs_runtime::adapter::verify_binders(
            &[Binder::Named {
                field: field.to_string(),
                slots,
            }],
            kernel,
        )?;
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use polydat::dsl::compile_interpreter;

    fn constants(name: &str) -> Option<Value> {
        match name {
            "label" => Some(Value::Str("BenchRow".into())),
            "limit" => Some(Value::U64(10)),
            _ => None,
        }
    }

    #[test]
    fn constants_are_written_in_and_cycle_values_become_parameters() {
        let s = compose(
            r"MATCH (n:{label} \{pk: {pk}\}) WHERE n.payload = '{payload}' \
              RETURN n.pk LIMIT {limit}",
            constants,
        )
        .unwrap();
        assert_eq!(
            s.text,
            r"MATCH (n:BenchRow {pk: $pk}) WHERE n.payload = $payload \
              RETURN n.pk LIMIT 10"
        );
        let names: Vec<&str> = s.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["pk", "payload"]);
    }

    #[test]
    fn a_name_used_twice_is_one_parameter() {
        let s = compose(
            "MATCH (a \\{k: {k}\\})-->(b \\{k: {k}\\}) RETURN b",
            constants,
        )
        .unwrap();
        assert_eq!(s.params.len(), 1);
        assert_eq!(s.text, "MATCH (a {k: $k})-->(b {k: $k}) RETURN b");
    }

    #[test]
    fn conflicting_assertions_on_one_name_are_refused() {
        let err = compose("RETURN {k:u64}, {k:str}", constants).unwrap_err();
        assert!(err.contains("two different type assertions"), "{err}");
    }

    #[test]
    fn an_unescaped_map_literal_is_refused_with_the_escape_to_write() {
        let err = compose("RETURN {a.b}", constants).unwrap_err();
        assert!(err.contains("Cypher map literal"), "{err}");
    }

    #[test]
    fn an_assertion_on_a_constant_is_refused() {
        let err = compose("MATCH (n:{label:str}) RETURN n", constants).unwrap_err();
        assert!(err.contains("phase constant"), "{err}");
    }

    fn kernel(src: &str) -> std::sync::Arc<dyn Kernel> {
        std::sync::Arc::new(compile_interpreter(src, &Default::default()).expect("compiles"))
    }

    #[test]
    fn parameters_are_planned_from_wire_types_and_verified() {
        let k = kernel(
            "input cycle: u64\n\
             pk := cycle\n\
             payload := format_u64(cycle, 10)\n\
             score := to_f64(cycle)\n",
        );
        let s = compose(
            "CREATE (:R \\{pk: {pk}, p: {payload}, s: {score}\\})",
            |_| None,
        )
        .unwrap();
        let plans = plan_params(&s, "cypher", &*k).unwrap();
        let by_name = |n: &str| plans.iter().find(|p| p.name == n).unwrap().encoding;
        assert_eq!(by_name("pk"), Encoding::U64Int);
        assert_eq!(by_name("payload"), Encoding::String);
        assert_eq!(by_name("score"), Encoding::Float);
    }

    #[test]
    fn an_undeclared_wire_is_refused_by_the_binder() {
        let k = kernel("input cycle: u64\npk := cycle\n");
        let s = compose("RETURN {nope}", |_| None).unwrap();
        let err = plan_params(&s, "cypher", &*k).unwrap_err();
        assert!(err.contains("nope"), "{err}");
    }

    #[test]
    fn an_assertion_the_wire_does_not_satisfy_is_refused() {
        let k = kernel("input cycle: u64\nname := format_u64(cycle, 10)\n");
        let s = compose("RETURN {name:i64}", |_| None).unwrap();
        let err = plan_params(&s, "cypher", &*k).unwrap_err();
        assert!(err.contains("name"), "{err}");
    }

    #[test]
    fn a_string_assertion_sends_any_wire_as_text() {
        let k = kernel("input cycle: u64\npk := cycle\n");
        let s = compose("RETURN {pk:str}", |_| None).unwrap();
        let plans = plan_params(&s, "cypher", &*k).unwrap();
        assert_eq!(plans[0].encoding, Encoding::Text);
    }
}
