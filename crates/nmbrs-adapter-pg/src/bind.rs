// SPDX-License-Identifier: Apache-2.0

//! Binding a cycle's values to a prepared statement's parameters.
//!
//! The server reports each parameter's type when the statement is
//! prepared. That type decides two things:
//!
//! - **The lvalue checked at construction** ([`port_type`]): the
//!   common scalar types map to a polydat type exactly; every other type
//!   is a `Str` slot that takes any value.
//! - **How a value is sent** ([`BoundValue`]): the exact types in the
//!   binary format, converted strictly (an exact value or a bind error,
//!   never a wrapped, truncated or zeroed one); every other type as
//!   text, which the server parses, so a value it cannot read fails that
//!   cycle with the server's own message.
//!
//! `Value::None` binds SQL `NULL` (SRD-74).
//!
//! A `vector` parameter (the pgvector extension type, which has no fixed
//! OID and is matched by name) takes a `vec_f32` / `vec_f64` wire, sent as
//! the extension's text form `[1,2.5,3]`, or a string already in that form.

use bytes::{BufMut, BytesMut};
use polydat::ast::{PortType, Value};
use tokio_postgres::types::{Format, IsNull, ToSql, Type};

/// The polydat lvalue type for a parameter of `ty`, and whether that is
/// a text slot standing in for a type with no exact mapping.
pub fn port_type(ty: &Type) -> (PortType, bool) {
    match *ty {
        Type::BOOL => (PortType::Bool, false),
        // A smallint is range-checked at bind time, as the CQL adapter
        // does for its narrow integers.
        Type::INT2 | Type::INT4 => (PortType::I32, false),
        Type::INT8 => (PortType::I64, false),
        Type::FLOAT4 => (PortType::F32, false),
        Type::FLOAT8 => (PortType::F64, false),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            (PortType::Str, false)
        }
        Type::BYTEA => (PortType::Bytes, false),
        _ => (PortType::Str, true),
    }
}

/// One parameter value, bound to the type the server reported for it.
#[derive(Debug)]
pub struct BoundValue<'a>(pub &'a Value);

type BoxError = Box<dyn std::error::Error + Sync + Send>;

impl ToSql for BoundValue<'_> {
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, BoxError> {
        let value = self.0;
        if matches!(value, Value::None) {
            return Ok(IsNull::Yes);
        }
        match *ty {
            Type::BOOL => out.put_u8(u8::from(bind_bool(value)?)),
            Type::INT2 => out.put_i16(bind_int(value, "smallint")?),
            Type::INT4 => out.put_i32(bind_int(value, "integer")?),
            Type::INT8 => out.put_i64(bind_int(value, "bigint")?),
            Type::FLOAT4 => out.put_f32(bind_f32(value)?),
            Type::FLOAT8 => out.put_f64(bind_f64(value)?),
            Type::BYTEA => match value {
                Value::Bytes(bytes) => out.put_slice(bytes),
                other => return Err(mismatch(other, "bytea").into()),
            },
            _ if ty.name() == "vector" => out.put_slice(vector_text(value)?.as_bytes()),
            // Text types, and every type sent as text (see `encode_format`).
            _ => out.put_slice(value.to_display_string().as_bytes()),
        }
        Ok(IsNull::No)
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    fn encode_format(&self, ty: &Type) -> Format {
        match port_type(ty) {
            (_, true) => Format::Text,
            (_, false) => Format::Binary,
        }
    }

    tokio_postgres::types::to_sql_checked!();
}

/// Convert `value` for an integer parameter of width `T`. `sql_type`
/// names the type in errors.
///
/// Takes `I64`; `U64` read as the `i64` it stores (polydat's
/// bit-stuffed convention, `Value::as_i64`); an integral, in-range
/// `F64`; or a `Str` that parses as a base-10 integer. The result must
/// fit the width.
pub fn bind_int<T: TryFrom<i64>>(value: &Value, sql_type: &str) -> Result<T, String> {
    let wide: i64 = match value {
        Value::I64(v) => *v,
        Value::U64(v) => *v as i64,
        Value::F64(v) => {
            if !v.is_finite() || v.fract() != 0.0 || *v < i64::MIN as f64 || *v >= i64::MAX as f64 {
                return Err(format!(
                    "F64 {v} is not an integer; a {sql_type} parameter takes whole numbers"
                ));
            }
            *v as i64
        }
        Value::Str(s) => s.parse::<i64>().map_err(|_| {
            format!("'{s}' is not an integer; a {sql_type} parameter takes whole numbers")
        })?,
        other => return Err(mismatch(other, sql_type)),
    };
    T::try_from(wide).map_err(|_| format!("{wide} is out of range for a {sql_type} parameter"))
}

/// Convert `value` for a `double precision` parameter.
pub fn bind_f64(value: &Value) -> Result<f64, String> {
    match value {
        Value::F64(v) => Ok(*v),
        Value::U64(v) => Ok(*v as f64),
        Value::I64(v) => Ok(*v as f64),
        Value::Str(s) => s.parse::<f64>().map_err(|_| {
            format!("'{s}' is not a number; a double precision parameter takes numbers")
        }),
        other => Err(mismatch(other, "double precision")),
    }
}

/// Convert `value` for a `real` parameter. A finite value too large for
/// `real` is an error, not infinity.
pub fn bind_f32(value: &Value) -> Result<f32, String> {
    let wide = bind_f64(value).map_err(|e| e.replace("double precision", "real"))?;
    let narrow = wide as f32;
    if wide.is_finite() && !narrow.is_finite() {
        return Err(format!("{wide} is out of range for a real parameter"));
    }
    Ok(narrow)
}

/// Convert `value` for a `boolean` parameter: `Bool`, or the `Str`
/// `true` / `false`. Numbers are not booleans.
pub fn bind_bool(value: &Value) -> Result<bool, String> {
    match value {
        Value::Bool(v) => Ok(*v),
        Value::Str(s) => match &**s {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(format!(
                "'{s}' is not a boolean; a boolean parameter takes true or false"
            )),
        },
        other => Err(mismatch(other, "boolean")),
    }
}

/// The pgvector text form of `value`: `[a,b,c]` with each element in
/// its shortest round-trip decimal. A string is sent as written; a
/// non-finite element is refused, as the server would refuse it.
pub fn vector_text(value: &Value) -> Result<String, String> {
    fn join<T: Copy + std::fmt::Display>(
        xs: &[T],
        finite: impl Fn(T) -> bool,
    ) -> Result<String, String> {
        let mut out = String::from("[");
        for (i, x) in xs.iter().enumerate() {
            if !finite(*x) {
                return Err(format!(
                    "vector element {i} is {x}; a vector holds finite numbers"
                ));
            }
            if i > 0 {
                out.push(',');
            }
            out.push_str(&x.to_string());
        }
        out.push(']');
        Ok(out)
    }
    match value {
        Value::VecF32(v) => join(v, f32::is_finite),
        Value::VecF64(v) => join(v, f64::is_finite),
        Value::Str(s) => Ok(s.to_string()),
        other => Err(mismatch(other, "vector")),
    }
}

fn mismatch(value: &Value, sql_type: &str) -> String {
    format!(
        "cannot bind {} {} to a {sql_type} parameter",
        value.type_name(),
        value.to_display_string()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    /// The bytes sent for `value` as `ty`, and whether they are text.
    fn encode(value: &Value, ty: &Type) -> Result<(Vec<u8>, bool), String> {
        let bound = BoundValue(value);
        let as_text = matches!(bound.encode_format(ty), Format::Text);
        let mut out = BytesMut::new();
        match bound.to_sql_checked(ty, &mut out) {
            Ok(IsNull::No) => Ok((out.to_vec(), as_text)),
            Ok(IsNull::Yes) => Ok((b"NULL".to_vec(), as_text)),
            Err(e) => Err(e.to_string()),
        }
    }

    #[test]
    fn exact_types_map_to_their_polydat_types() {
        assert_eq!(port_type(&Type::INT4), (PortType::I32, false));
        assert_eq!(port_type(&Type::INT8), (PortType::I64, false));
        assert_eq!(port_type(&Type::FLOAT8), (PortType::F64, false));
        assert_eq!(port_type(&Type::VARCHAR), (PortType::Str, false));
        assert_eq!(port_type(&Type::TIMESTAMP), (PortType::Str, true));
        assert_eq!(port_type(&Type::NUMERIC), (PortType::Str, true));
    }

    #[test]
    fn integers_bind_exactly_or_fail() {
        assert_eq!(bind_int::<i32>(&Value::U64(7), "integer"), Ok(7));
        assert_eq!(bind_int::<i16>(&s("-42"), "smallint"), Ok(-42));
        assert_eq!(bind_int::<i64>(&Value::U64(u64::MAX), "bigint"), Ok(-1));
        for (bad, why) in [
            (s("12abc"), "not an integer"),
            (Value::F64(3.5), "not an integer"),
            (Value::U64(1 << 40), "out of range"),
            (Value::Bool(true), "cannot bind"),
        ] {
            let err = bind_int::<i32>(&bad, "integer").expect_err("must reject");
            assert!(err.contains(why), "{bad:?}: {err}");
        }
    }

    #[test]
    fn floats_and_booleans_bind_exactly_or_fail() {
        assert_eq!(bind_f64(&s("1e3")), Ok(1000.0));
        assert!(bind_f32(&Value::F64(1e300)).unwrap_err().contains("real"));
        assert_eq!(bind_bool(&s("false")), Ok(false));
        assert!(bind_bool(&Value::U64(1)).is_err());
    }

    #[test]
    fn vectors_bind_as_pgvector_text() {
        let vt = Type::new(
            "vector".into(),
            99_999,
            tokio_postgres::types::Kind::Simple,
            "public".into(),
        );
        let v = Value::VecF32(polydat::ast::SliceArc::from_vec(vec![1.0f32, 2.5, -0.125]));
        assert_eq!(encode(&v, &vt).unwrap(), (b"[1,2.5,-0.125]".to_vec(), true));
        assert_eq!(encode(&s("[1,2]"), &vt).unwrap().0, b"[1,2]".to_vec());
        let bad = Value::VecF64(polydat::ast::SliceArc::from_vec(vec![1.0, f64::NAN]));
        assert!(encode(&bad, &vt).unwrap_err().contains("finite"));
        assert!(
            encode(&Value::Bool(true), &vt)
                .unwrap_err()
                .contains("vector")
        );
    }

    #[test]
    fn exact_types_are_sent_binary_and_others_as_text() {
        assert_eq!(
            encode(&Value::U64(5), &Type::INT4).unwrap(),
            (vec![0, 0, 0, 5], false)
        );
        assert_eq!(
            encode(&s("2024-01-02 03:04:05"), &Type::TIMESTAMP).unwrap(),
            (b"2024-01-02 03:04:05".to_vec(), true)
        );
        assert_eq!(
            encode(&Value::F64(1.5), &Type::NUMERIC).unwrap(),
            (b"1.5".to_vec(), true)
        );
        assert_eq!(
            encode(&Value::None, &Type::INT8).unwrap().0,
            b"NULL".to_vec()
        );
        assert!(
            encode(&s("x"), &Type::BYTEA)
                .unwrap_err()
                .contains("cannot bind")
        );
    }
}
