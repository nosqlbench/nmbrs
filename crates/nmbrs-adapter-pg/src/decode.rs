// SPDX-License-Identifier: Apache-2.0

//! A result cell, as JSON.
//!
//! A prepared statement's rows arrive in the binary format. [`Cell`]
//! reads every type: the common ones to their natural JSON form, and
//! any other to `{"type": <name>, "hex": <bytes>}`, which says what it
//! is rather than pretending to be something else.
//!
//! | Type | JSON |
//! |---|---|
//! | `boolean` | bool |
//! | `smallint`, `integer`, `bigint`, `oid` | number |
//! | `real`, `double precision` | number; `NaN`, `Infinity`, `-Infinity` as strings |
//! | `numeric` | string, exact (`"12.50"`), or `"NaN"` / `"Infinity"` / `"-Infinity"` |
//! | text types | string |
//! | `bytea` | string, `\x` + hex |
//! | `json`, `jsonb` | the JSON value |
//! | `uuid` | string |
//! | `date` | string `YYYY-MM-DD`; `infinity` / `-infinity` |
//! | `timestamp` | string `YYYY-MM-DD HH:MM:SS[.ffffff]` |
//! | `timestamptz` | the same with `+00` |
//! | `vector` (pgvector) | array of numbers |
//!
//! The simple-query protocol returns text, which needs none of this:
//! each cell is the server's own text (see the crate docs).

use serde_json::Value as J;
use tokio_postgres::types::{FromSql, Type};

type BoxError = Box<dyn std::error::Error + Sync + Send>;

/// One result cell, decoded to JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Cell(pub J);

impl<'a> FromSql<'a> for Cell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, BoxError> {
        decode(ty, raw).map(Cell)
    }

    fn from_sql_null(_ty: &Type) -> Result<Self, BoxError> {
        Ok(Cell(J::Null))
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }
}

fn decode(ty: &Type, raw: &[u8]) -> Result<J, BoxError> {
    Ok(match *ty {
        Type::BOOL => J::Bool(fixed::<1>(ty, raw)?[0] != 0),
        Type::INT2 => J::from(i16::from_be_bytes(fixed(ty, raw)?)),
        Type::INT4 => J::from(i32::from_be_bytes(fixed(ty, raw)?)),
        Type::INT8 => J::from(i64::from_be_bytes(fixed(ty, raw)?)),
        Type::OID => J::from(u32::from_be_bytes(fixed(ty, raw)?)),
        Type::FLOAT4 => float(f64::from(f32::from_be_bytes(fixed(ty, raw)?))),
        Type::FLOAT8 => float(f64::from_be_bytes(fixed(ty, raw)?)),
        Type::NUMERIC => J::String(numeric(raw)?),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            J::String(std::str::from_utf8(raw)?.to_string())
        }
        Type::BYTEA => J::String(format!("\\x{}", hex(raw))),
        Type::JSON => serde_json::from_slice(raw)?,
        Type::JSONB => match raw.split_first() {
            Some((1, rest)) => serde_json::from_slice(rest)?,
            _ => {
                return Err(format!("jsonb: unknown format version in {} bytes", raw.len()).into());
            }
        },
        Type::UUID => J::String(uuid(fixed(ty, raw)?)),
        Type::DATE => J::String(date(i32::from_be_bytes(fixed(ty, raw)?))),
        Type::TIMESTAMP => J::String(timestamp(i64::from_be_bytes(fixed(ty, raw)?))),
        Type::TIMESTAMPTZ => {
            let ts = timestamp(i64::from_be_bytes(fixed(ty, raw)?));
            J::String(if ts.ends_with("infinity") {
                ts
            } else {
                format!("{ts}+00")
            })
        }
        _ if ty.name() == "vector" => vector(raw)?,
        _ => serde_json::json!({ "type": ty.name(), "hex": hex(raw) }),
    })
}

/// pgvector's binary form: `dim: u16`, an unused `u16`, then `dim`
/// big-endian `f32`s.
fn vector(raw: &[u8]) -> Result<J, BoxError> {
    let (head, body) = raw
        .split_at_checked(4)
        .ok_or_else(|| format!("vector: {} bytes is shorter than its header", raw.len()))?;
    let dim = usize::from(u16::from_be_bytes([head[0], head[1]]));
    if body.len() != dim * 4 {
        return Err(format!(
            "vector: dim {dim} needs {} bytes, got {}",
            dim * 4,
            body.len()
        )
        .into());
    }
    Ok(J::Array(
        body.as_chunks::<4>()
            .0
            .iter()
            .map(|&c| float(f64::from(f32::from_be_bytes(c))))
            .collect(),
    ))
}

/// The cell's bytes as an array of exactly `N`, or an error naming the type.
fn fixed<const N: usize>(ty: &Type, raw: &[u8]) -> Result<[u8; N], BoxError> {
    raw.try_into()
        .map_err(|_| format!("{}: expected {N} bytes, got {}", ty.name(), raw.len()).into())
}

fn float(v: f64) -> J {
    if v.is_nan() {
        J::String("NaN".into())
    } else if v == f64::INFINITY {
        J::String("Infinity".into())
    } else if v == f64::NEG_INFINITY {
        J::String("-Infinity".into())
    } else {
        serde_json::Number::from_f64(v).map_or(J::Null, J::Number)
    }
}

fn hex(raw: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(raw.len() * 2);
    for byte in raw {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn uuid(b: [u8; 16]) -> String {
    let h = hex(&b);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The binary `numeric` format: `ndigits`, `weight`, `sign`, `dscale`
/// (each i16/u16), then `ndigits` base-10000 digits, the first of which
/// is the 10000^weight place.
fn numeric(raw: &[u8]) -> Result<String, BoxError> {
    const POSITIVE: u16 = 0x0000;
    const NEGATIVE: u16 = 0x4000;
    const NAN: u16 = 0xC000;
    const PINF: u16 = 0xD000;
    const NINF: u16 = 0xF000;
    if raw.len() < 8 {
        return Err(format!("numeric: header needs 8 bytes, got {}", raw.len()).into());
    }
    let word = |i: usize| u16::from_be_bytes([raw[i], raw[i + 1]]);
    let ndigits = usize::from(word(0));
    let weight = i32::from(word(2) as i16);
    let sign = word(4);
    let dscale = usize::from(word(6));
    if raw.len() != 8 + 2 * ndigits {
        return Err(format!(
            "numeric: {ndigits} digits need {} bytes, got {}",
            8 + 2 * ndigits,
            raw.len()
        )
        .into());
    }
    match sign {
        NAN => return Ok("NaN".into()),
        PINF => return Ok("Infinity".into()),
        NINF => return Ok("-Infinity".into()),
        POSITIVE | NEGATIVE => {}
        other => return Err(format!("numeric: unknown sign word {other:#06x}").into()),
    }
    let digit = |i: i32| -> u16 {
        usize::try_from(i)
            .ok()
            .filter(|&i| i < ndigits)
            .map_or(0, |i| word(8 + 2 * i))
    };
    let mut out = String::new();
    if sign == NEGATIVE {
        out.push('-');
    }
    // Integer part: groups for weights weight..=0.
    if weight < 0 {
        out.push('0');
    } else {
        for i in 0..=weight {
            let d = digit(i);
            if i == 0 {
                out.push_str(&d.to_string());
            } else {
                out.push_str(&format!("{d:04}"));
            }
        }
    }
    if dscale > 0 {
        out.push('.');
        let mut frac = String::new();
        let mut i = weight + 1;
        while frac.len() < dscale {
            frac.push_str(&format!("{:04}", digit(i)));
            i += 1;
        }
        frac.truncate(dscale);
        out.push_str(&frac);
    }
    Ok(out)
}

/// Days since 2000-01-01 as a proleptic Gregorian date.
fn date(days: i32) -> String {
    match days {
        i32::MAX => "infinity".into(),
        i32::MIN => "-infinity".into(),
        _ => {
            let (y, m, d) = civil_from_days(i64::from(days) + 10_957);
            format!("{y:04}-{m:02}-{d:02}")
        }
    }
}

/// Microseconds since 2000-01-01 00:00:00.
fn timestamp(micros: i64) -> String {
    match micros {
        i64::MAX => "infinity".into(),
        i64::MIN => "-infinity".into(),
        _ => {
            let days = micros.div_euclid(86_400_000_000);
            let rem = micros.rem_euclid(86_400_000_000);
            let (y, m, d) = civil_from_days(days + 10_957);
            let secs = rem / 1_000_000;
            let frac = rem % 1_000_000;
            let base = format!(
                "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            );
            if frac == 0 {
                base
            } else {
                let f = format!("{frac:06}");
                format!("{base}.{}", f.trim_end_matches('0'))
            }
        }
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian
/// (H. Hinnant, "chrono-Compatible Low-Level Date Algorithms").
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(ndigits: u16, weight: i16, sign: u16, dscale: u16, digits: &[u16]) -> Vec<u8> {
        let mut raw = Vec::new();
        for w in [ndigits, weight as u16, sign, dscale] {
            raw.extend_from_slice(&w.to_be_bytes());
        }
        for d in digits {
            raw.extend_from_slice(&d.to_be_bytes());
        }
        raw
    }

    #[test]
    fn numerics_render_exactly() {
        // 12.50
        assert_eq!(numeric(&num(2, 0, 0, 2, &[12, 5000])).unwrap(), "12.50");
        // -123456789.0001
        assert_eq!(
            numeric(&num(4, 2, 0x4000, 4, &[1, 2345, 6789, 1])).unwrap(),
            "-123456789.0001"
        );
        // 0.000012 = 1200 at the 10000^-2 place (weight -2)
        assert_eq!(numeric(&num(1, -2, 0, 6, &[1200])).unwrap(), "0.000012");
        // 0 with scale 0
        assert_eq!(numeric(&num(0, 0, 0, 0, &[])).unwrap(), "0");
        // 20000 (trailing zero groups are omitted on the wire)
        assert_eq!(numeric(&num(1, 1, 0, 0, &[2])).unwrap(), "20000");
        assert_eq!(numeric(&num(0, 0, 0xC000, 0, &[])).unwrap(), "NaN");
        assert!(numeric(&[0, 1]).is_err());
    }

    #[test]
    fn dates_and_timestamps_render_from_the_2000_epoch() {
        assert_eq!(date(0), "2000-01-01");
        assert_eq!(date(-1), "1999-12-31");
        assert_eq!(date(8_825), "2024-02-29");
        assert_eq!(timestamp(0), "2000-01-01 00:00:00");
        assert_eq!(timestamp(-1), "1999-12-31 23:59:59.999999");
        assert_eq!(
            timestamp(86_400_000_000 + 3_723_500_000),
            "2000-01-02 01:02:03.5"
        );
        assert_eq!(timestamp(i64::MAX), "infinity");
    }

    #[test]
    fn vectors_decode_to_number_arrays() {
        let vt = Type::new(
            "vector".into(),
            99_999,
            tokio_postgres::types::Kind::Simple,
            "public".into(),
        );
        let mut raw = vec![0, 2, 0, 0];
        raw.extend_from_slice(&1.5f32.to_be_bytes());
        raw.extend_from_slice(&(-2.0f32).to_be_bytes());
        assert_eq!(decode(&vt, &raw).unwrap(), serde_json::json!([1.5, -2.0]));
        assert!(decode(&vt, &raw[..6]).is_err(), "a short body is an error");
        assert!(decode(&vt, &[0, 1]).is_err(), "a short header is an error");
    }

    #[test]
    fn cells_decode_by_type() {
        assert_eq!(
            decode(&Type::INT8, &7i64.to_be_bytes()).unwrap(),
            J::from(7)
        );
        assert_eq!(
            decode(&Type::FLOAT8, &f64::NAN.to_be_bytes()).unwrap(),
            J::String("NaN".into())
        );
        assert_eq!(
            decode(&Type::BYTEA, &[0xde, 0xad]).unwrap(),
            J::String("\\xdead".into())
        );
        assert_eq!(
            decode(&Type::JSONB, b"\x01{\"a\":1}").unwrap(),
            serde_json::json!({"a": 1})
        );
        assert_eq!(
            decode(&Type::INET, &[1, 2]).unwrap(),
            serde_json::json!({"type": "inet", "hex": "0102"})
        );
        assert!(decode(&Type::INT4, &[0, 1]).is_err());
    }
}
