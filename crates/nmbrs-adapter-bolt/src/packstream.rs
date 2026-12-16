// SPDX-License-Identifier: Apache-2.0

//! PackStream: the value encoding every Bolt message is written in.
//!
//! A value is one marker byte, sometimes followed by a size and a
//! payload. This module encodes and decodes the eight core types
//! (null, boolean, integer, float, bytes, string, list, map) and the
//! structure type that carries both Bolt messages and graph values
//! (node, relationship, path, temporal and spatial values).
//!
//! Decoding is strict: a truncated buffer, an unknown marker, a map
//! key that is not a string, or a string that is not UTF-8 is an
//! error. Nesting is bounded by [`MAX_DEPTH`] so a hostile or broken
//! peer cannot exhaust the stack.

use std::fmt;

/// The deepest nesting of lists, maps and structures the decoder
/// accepts. Deeper input is refused, not recursed into.
pub const MAX_DEPTH: usize = 64;

/// One PackStream value.
#[derive(Debug, Clone, PartialEq)]
pub enum PackValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Bytes(Vec<u8>),
    String(String),
    List(Vec<PackValue>),
    /// A map, in wire order. Keys are unique on the wire; the decoder
    /// does not deduplicate, and the encoder writes what it is given.
    Map(Vec<(String, PackValue)>),
    /// A structure: a one-byte tag and its fields.
    Struct {
        tag: u8,
        fields: Vec<PackValue>,
    },
}

/// Why a buffer could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The buffer ended inside a value.
    Truncated { needed: usize, at: usize },
    /// A marker byte no PackStream type uses.
    UnknownMarker { marker: u8, at: usize },
    /// A map key that is not a string.
    NonStringKey { at: usize },
    /// A string payload that is not UTF-8.
    InvalidUtf8 { at: usize },
    /// Nesting deeper than [`MAX_DEPTH`].
    TooDeep,
    /// Bytes left over after the value that was expected to fill the
    /// buffer.
    TrailingBytes { at: usize, len: usize },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated { needed, at } => {
                write!(f, "truncated: {needed} more byte(s) needed at offset {at}")
            }
            DecodeError::UnknownMarker { marker, at } => {
                write!(f, "unknown marker 0x{marker:02X} at offset {at}")
            }
            DecodeError::NonStringKey { at } => write!(f, "map key at offset {at} is not a string"),
            DecodeError::InvalidUtf8 { at } => write!(f, "string at offset {at} is not UTF-8"),
            DecodeError::TooDeep => write!(f, "nesting deeper than {MAX_DEPTH}"),
            DecodeError::TrailingBytes { at, len } => {
                write!(f, "{} trailing byte(s) after offset {at}", len - at)
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// Why a value could not be encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// A string, byte array, list or map longer than PackStream's
    /// 32-bit size field.
    TooLong { kind: &'static str, len: usize },
    /// A structure with more than 15 fields.
    TooManyFields { tag: u8, len: usize },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::TooLong { kind, len } => {
                write!(f, "{kind} of length {len} exceeds PackStream's 32-bit size")
            }
            EncodeError::TooManyFields { tag, len } => {
                write!(f, "structure 0x{tag:02X} has {len} fields; at most 15 fit")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

impl PackValue {
    /// Append this value's encoding to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            PackValue::Null => out.push(0xC0),
            PackValue::Bool(false) => out.push(0xC2),
            PackValue::Bool(true) => out.push(0xC3),
            PackValue::Int(v) => encode_int(*v, out),
            PackValue::Float(v) => {
                out.push(0xC1);
                out.extend_from_slice(&v.to_be_bytes());
            }
            PackValue::Bytes(b) => {
                encode_size(
                    b.len(),
                    [None, Some(0xCC), Some(0xCD), Some(0xCE)],
                    "bytes",
                    out,
                )?;
                out.extend_from_slice(b);
            }
            PackValue::String(s) => {
                encode_size(
                    s.len(),
                    [Some(0x80), Some(0xD0), Some(0xD1), Some(0xD2)],
                    "string",
                    out,
                )?;
                out.extend_from_slice(s.as_bytes());
            }
            PackValue::List(items) => {
                encode_size(
                    items.len(),
                    [Some(0x90), Some(0xD4), Some(0xD5), Some(0xD6)],
                    "list",
                    out,
                )?;
                for item in items {
                    item.encode(out)?;
                }
            }
            PackValue::Map(entries) => {
                encode_size(
                    entries.len(),
                    [Some(0xA0), Some(0xD8), Some(0xD9), Some(0xDA)],
                    "map",
                    out,
                )?;
                for (key, value) in entries {
                    PackValue::String(key.clone()).encode(out)?;
                    value.encode(out)?;
                }
            }
            PackValue::Struct { tag, fields } => {
                if fields.len() > 15 {
                    return Err(EncodeError::TooManyFields {
                        tag: *tag,
                        len: fields.len(),
                    });
                }
                out.push(0xB0 | fields.len() as u8);
                out.push(*tag);
                for field in fields {
                    field.encode(out)?;
                }
            }
        }
        Ok(())
    }

    /// Decode exactly one value that fills `buf`.
    pub fn decode_exact(buf: &[u8]) -> Result<PackValue, DecodeError> {
        let mut reader = Reader { buf, at: 0 };
        let value = reader.value(0)?;
        if reader.at != buf.len() {
            return Err(DecodeError::TrailingBytes {
                at: reader.at,
                len: buf.len(),
            });
        }
        Ok(value)
    }

    /// The value of `key` when this is a map that has it.
    pub fn get(&self, key: &str) -> Option<&PackValue> {
        match self {
            PackValue::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The name of this value's PackStream type, for messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            PackValue::Null => "null",
            PackValue::Bool(_) => "boolean",
            PackValue::Int(_) => "integer",
            PackValue::Float(_) => "float",
            PackValue::Bytes(_) => "bytes",
            PackValue::String(_) => "string",
            PackValue::List(_) => "list",
            PackValue::Map(_) => "map",
            PackValue::Struct { .. } => "structure",
        }
    }
}

/// Integers take the smallest of PackStream's five widths that holds
/// them: tiny (one byte, -16..=127), then 8, 16, 32 and 64 bits.
fn encode_int(v: i64, out: &mut Vec<u8>) {
    if (-16..=127).contains(&v) {
        out.push(v as i8 as u8);
    } else if (i8::MIN as i64..=i8::MAX as i64).contains(&v) {
        out.push(0xC8);
        out.push(v as i8 as u8);
    } else if (i16::MIN as i64..=i16::MAX as i64).contains(&v) {
        out.push(0xC9);
        out.extend_from_slice(&(v as i16).to_be_bytes());
    } else if (i32::MIN as i64..=i32::MAX as i64).contains(&v) {
        out.push(0xCA);
        out.extend_from_slice(&(v as i32).to_be_bytes());
    } else {
        out.push(0xCB);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// Write a size header. `markers` holds the tiny marker (size in the
/// low nibble, sizes 0..=15) and the 8-, 16- and 32-bit size markers;
/// bytes have no tiny form.
fn encode_size(
    len: usize,
    markers: [Option<u8>; 4],
    kind: &'static str,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    match (markers[0], len) {
        (Some(tiny), 0..=15) => out.push(tiny | len as u8),
        _ if len <= u8::MAX as usize => {
            out.push(markers[1].expect("every sized type has an 8-bit marker"));
            out.push(len as u8);
        }
        _ if len <= u16::MAX as usize => {
            out.push(markers[2].expect("every sized type has a 16-bit marker"));
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        _ if len <= u32::MAX as usize => {
            out.push(markers[3].expect("every sized type has a 32-bit marker"));
            out.extend_from_slice(&(len as u32).to_be_bytes());
        }
        _ => return Err(EncodeError::TooLong { kind, len }),
    }
    Ok(())
}

struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        let end = self.at.checked_add(n).filter(|&end| end <= self.buf.len());
        let Some(end) = end else {
            return Err(DecodeError::Truncated {
                needed: n - (self.buf.len() - self.at),
                at: self.at,
            });
        };
        let slice = &self.buf[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }

    fn be<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn size(&mut self, width: u8) -> Result<usize, DecodeError> {
        Ok(match width {
            1 => self.u8()? as usize,
            2 => u16::from_be_bytes(self.be()?) as usize,
            _ => u32::from_be_bytes(self.be()?) as usize,
        })
    }

    fn string(&mut self, len: usize) -> Result<String, DecodeError> {
        let at = self.at;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| DecodeError::InvalidUtf8 { at })
    }

    fn list(&mut self, len: usize, depth: usize) -> Result<PackValue, DecodeError> {
        // A declared size larger than what is left cannot be honest;
        // bound the allocation by the bytes that remain (every item is
        // at least one byte).
        let mut items = Vec::with_capacity(len.min(self.buf.len() - self.at));
        for _ in 0..len {
            items.push(self.value(depth + 1)?);
        }
        Ok(PackValue::List(items))
    }

    fn map(&mut self, len: usize, depth: usize) -> Result<PackValue, DecodeError> {
        let mut entries = Vec::with_capacity(len.min(self.buf.len() - self.at));
        for _ in 0..len {
            let at = self.at;
            let key = match self.value(depth + 1)? {
                PackValue::String(s) => s,
                _ => return Err(DecodeError::NonStringKey { at }),
            };
            entries.push((key, self.value(depth + 1)?));
        }
        Ok(PackValue::Map(entries))
    }

    fn structure(&mut self, len: usize, depth: usize) -> Result<PackValue, DecodeError> {
        let tag = self.u8()?;
        let mut fields = Vec::with_capacity(len);
        for _ in 0..len {
            fields.push(self.value(depth + 1)?);
        }
        Ok(PackValue::Struct { tag, fields })
    }

    fn value(&mut self, depth: usize) -> Result<PackValue, DecodeError> {
        if depth > MAX_DEPTH {
            return Err(DecodeError::TooDeep);
        }
        let at = self.at;
        let marker = self.u8()?;
        let value = match marker {
            0x00..=0x7F => PackValue::Int(marker as i64),
            0xF0..=0xFF => PackValue::Int(marker as i8 as i64),
            0x80..=0x8F => PackValue::String(self.string((marker & 0x0F) as usize)?),
            0x90..=0x9F => self.list((marker & 0x0F) as usize, depth)?,
            0xA0..=0xAF => self.map((marker & 0x0F) as usize, depth)?,
            0xB0..=0xBF => self.structure((marker & 0x0F) as usize, depth)?,
            0xC0 => PackValue::Null,
            0xC1 => PackValue::Float(f64::from_be_bytes(self.be()?)),
            0xC2 => PackValue::Bool(false),
            0xC3 => PackValue::Bool(true),
            0xC8 => PackValue::Int(i8::from_be_bytes(self.be()?) as i64),
            0xC9 => PackValue::Int(i16::from_be_bytes(self.be()?) as i64),
            0xCA => PackValue::Int(i32::from_be_bytes(self.be()?) as i64),
            0xCB => PackValue::Int(i64::from_be_bytes(self.be()?)),
            0xCC..=0xCE => {
                let len = self.size(1 << (marker - 0xCC))?;
                PackValue::Bytes(self.take(len)?.to_vec())
            }
            0xD0..=0xD2 => {
                let len = self.size(1 << (marker - 0xD0))?;
                PackValue::String(self.string(len)?)
            }
            0xD4..=0xD6 => {
                let len = self.size(1 << (marker - 0xD4))?;
                self.list(len, depth)?
            }
            0xD8..=0xDA => {
                let len = self.size(1 << (marker - 0xD8))?;
                self.map(len, depth)?
            }
            _ => return Err(DecodeError::UnknownMarker { marker, at }),
        };
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(v: &PackValue) -> Vec<u8> {
        let mut out = Vec::new();
        v.encode(&mut out).expect("encodes");
        out
    }

    fn roundtrip(v: PackValue) {
        let bytes = encoded(&v);
        assert_eq!(PackValue::decode_exact(&bytes).expect("decodes"), v);
    }

    /// The byte sequences the PackStream specification gives for its
    /// integer width boundaries.
    #[test]
    fn integers_take_the_smallest_width() {
        for (v, bytes) in [
            (0i64, vec![0x00]),
            (127, vec![0x7F]),
            (-16, vec![0xF0]),
            (-17, vec![0xC8, 0xEF]),
            (-128, vec![0xC8, 0x80]),
            (128, vec![0xC9, 0x00, 0x80]),
            (32_768, vec![0xCA, 0x00, 0x00, 0x80, 0x00]),
            (
                2_147_483_648,
                vec![0xCB, 0, 0, 0, 0, 0x80, 0x00, 0x00, 0x00],
            ),
        ] {
            assert_eq!(encoded(&PackValue::Int(v)), bytes, "{v}");
            roundtrip(PackValue::Int(v));
        }
        roundtrip(PackValue::Int(i64::MIN));
        roundtrip(PackValue::Int(i64::MAX));
    }

    #[test]
    fn strings_use_tiny_and_sized_headers() {
        assert_eq!(encoded(&PackValue::String("a".into())), vec![0x81, b'a']);
        let s16 = "x".repeat(16);
        assert_eq!(&encoded(&PackValue::String(s16.clone()))[..2], &[0xD0, 16]);
        let s300 = "y".repeat(300);
        assert_eq!(
            &encoded(&PackValue::String(s300.clone()))[..3],
            &[0xD1, 0x01, 0x2C]
        );
        roundtrip(PackValue::String(s16));
        roundtrip(PackValue::String(s300));
        roundtrip(PackValue::String("grüße".into()));
    }

    #[test]
    fn composite_values_roundtrip() {
        roundtrip(PackValue::Null);
        roundtrip(PackValue::Bool(true));
        roundtrip(PackValue::Float(-1.5));
        roundtrip(PackValue::Bytes(vec![0, 1, 2, 255]));
        roundtrip(PackValue::List((0..20).map(PackValue::Int).collect()));
        roundtrip(PackValue::Map(vec![
            ("pk".into(), PackValue::Int(7)),
            ("payload".into(), PackValue::String("abc".into())),
            ("nested".into(), PackValue::List(vec![PackValue::Null])),
        ]));
        roundtrip(PackValue::Struct {
            tag: 0x4E,
            fields: vec![
                PackValue::Int(1),
                PackValue::List(vec![PackValue::String("L".into())]),
                PackValue::Map(vec![]),
                PackValue::String("4:abc:1".into()),
            ],
        });
    }

    #[test]
    fn bytes_have_no_tiny_form() {
        assert_eq!(encoded(&PackValue::Bytes(vec![9])), vec![0xCC, 1, 9]);
    }

    #[test]
    fn malformed_input_is_refused() {
        assert!(matches!(
            PackValue::decode_exact(&[0xD0]),
            Err(DecodeError::Truncated { .. })
        ));
        assert!(matches!(
            PackValue::decode_exact(&[0x85, b'a']),
            Err(DecodeError::Truncated { .. })
        ));
        assert!(matches!(
            PackValue::decode_exact(&[0xC7]),
            Err(DecodeError::UnknownMarker { marker: 0xC7, .. })
        ));
        assert!(matches!(
            PackValue::decode_exact(&[0xA1, 0x01, 0x01]),
            Err(DecodeError::NonStringKey { .. })
        ));
        assert!(matches!(
            PackValue::decode_exact(&[0x82, 0xFF, 0xFE]),
            Err(DecodeError::InvalidUtf8 { .. })
        ));
        assert!(matches!(
            PackValue::decode_exact(&[0x01, 0x02]),
            Err(DecodeError::TrailingBytes { .. })
        ));
        // A list nested past the limit.
        let deep = vec![0x91; MAX_DEPTH + 2];
        assert_eq!(PackValue::decode_exact(&deep), Err(DecodeError::TooDeep));
    }

    #[test]
    fn a_structure_holds_at_most_fifteen_fields() {
        let s = PackValue::Struct {
            tag: 1,
            fields: vec![PackValue::Null; 16],
        };
        assert!(matches!(
            s.encode(&mut Vec::new()),
            Err(EncodeError::TooManyFields { len: 16, .. })
        ));
    }
}
