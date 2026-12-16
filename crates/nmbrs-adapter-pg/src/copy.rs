// SPDX-License-Identifier: Apache-2.0

//! Rows for `COPY … FROM STDIN` in the text format.
//!
//! One row per line, columns separated by a tab, `\N` for `NULL`, and a
//! backslash, tab, newline or carriage return inside a value escaped
//! (PostgreSQL, "COPY", File Formats, Text Format).
//!
//! | Value | Written as |
//! |---|---|
//! | `None` | `\N` |
//! | `Bool` | `t` / `f` |
//! | `U64`, `I64` | decimal |
//! | `F64` | shortest round-trip decimal; `NaN`, `Infinity`, `-Infinity` |
//! | `Bytes` | `\\x` + hex (a `bytea` hex literal, its backslash escaped) |
//! | `Json` | its JSON text, escaped |
//! | anything else | its display string, escaped |

use polydat::ast::Value;

/// The column names of a `COPY table (a, b, c) FROM STDIN` statement,
/// or `None` when it names no column list.
pub fn statement_columns(statement: &str) -> Option<Vec<String>> {
    let open = statement.find('(')?;
    let from = statement.to_ascii_uppercase().find(" FROM ")?;
    if open > from {
        return None;
    }
    let close = open + statement[open..].find(')')?;
    let columns: Vec<String> = statement[open + 1..close]
        .split(',')
        .map(|c| c.trim().trim_matches('"').to_string())
        .collect();
    columns.iter().all(|c| !c.is_empty()).then_some(columns)
}

/// Append one row's line to `out`.
pub fn write_row(out: &mut Vec<u8>, values: &[Value]) {
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(b'\t');
        }
        write_value(out, value);
    }
    out.push(b'\n');
}

fn write_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::None => out.extend_from_slice(b"\\N"),
        Value::Bool(b) => out.push(if *b { b't' } else { b'f' }),
        Value::U64(v) => out.extend_from_slice(v.to_string().as_bytes()),
        Value::I64(v) => out.extend_from_slice(v.to_string().as_bytes()),
        Value::F64(v) if v.is_nan() => out.extend_from_slice(b"NaN"),
        Value::F64(v) if v.is_infinite() => out.extend_from_slice(if *v > 0.0 {
            b"Infinity".as_slice()
        } else {
            b"-Infinity".as_slice()
        }),
        Value::F64(v) => out.extend_from_slice(format!("{v:?}").as_bytes()),
        Value::Bytes(bytes) => {
            out.extend_from_slice(b"\\\\x");
            for byte in bytes.iter() {
                out.extend_from_slice(format!("{byte:02x}").as_bytes());
            }
        }
        Value::Json(json) => escape(out, &json.to_string()),
        Value::Str(s) => escape(out, s),
        other => escape(out, &other.to_display_string()),
    }
}

fn escape(out: &mut Vec<u8>, text: &str) {
    for byte in text.bytes() {
        match byte {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(values: &[Value]) -> String {
        let mut out = Vec::new();
        write_row(&mut out, values);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn values_are_written_in_the_text_format() {
        assert_eq!(
            line(&[
                Value::U64(7),
                Value::I64(-3),
                Value::F64(0.1),
                Value::F64(1e300),
                Value::Bool(true),
                Value::None,
                Value::Str("a\tb\\c\nd".into()),
                Value::Bytes(vec![0xde, 0xad].into()),
            ]),
            "7\t-3\t0.1\t1e300\tt\t\\N\ta\\tb\\\\c\\nd\t\\\\xdead\n"
        );
        assert_eq!(line(&[Value::F64(f64::NEG_INFINITY)]), "-Infinity\n");
        assert_eq!(line(&[Value::F64(2.0)]), "2.0\n");
    }

    #[test]
    fn a_statements_column_list_names_the_columns() {
        assert_eq!(
            statement_columns("COPY hits (id, \"Title\", url) FROM STDIN"),
            Some(vec!["id".into(), "Title".into(), "url".into()])
        );
        assert_eq!(statement_columns("COPY hits FROM STDIN"), None);
        assert_eq!(
            statement_columns("COPY hits FROM STDIN WITH (FORMAT text)"),
            None
        );
    }
}
