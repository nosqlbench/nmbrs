// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The CQL dialect over dataset structure (SRD-115 §4.3, D-14).
//!
//! A predicated dataset reaches this adapter as structure, never as
//! statement text: a predicate's *form* as a tree with open slots, a
//! metadata record's *layout* as typed fields, and per cycle the
//! values a record holds. This module is the adapter's own transform
//! from that structure to CQL, shared by every engine:
//!
//! - [`super::fragment_syntax`] writes the syntax: a form's `WHERE`
//!   conditions, a record's `VALUES` markers, a layout's column
//!   definitions.
//! - [`CqlType`] is the one table from a dataset bind type to a CQL
//!   type. The column a type is given and the way a value of that
//!   type is bound are one contract, so both read this table.
//! - [`Bound`] is a value on its way to a driver, borrowed from the
//!   record, and [`bound_field`] / [`bound_comparand`] produce it.
//! - [`super::fragment_collections`] does the same for a record field
//!   that holds a list, a set or a map.
//!
//! Nothing here checks a value against what the dataset's publishing
//! standards already guarantee (SRD-115 D-11): a field is read as the
//! type its layout declares, and a comparand is converted to its
//! field's type. A conversion that has no defined result, such as text
//! for an integer column, is an error because there is nothing to
//! bind, not because the value was inspected for validity.

use polydat::dataset_value::vectordata::binding::BindType;
use polydat::dataset_value::vectordata::formats::mnode::scan::Field;
use polydat::dataset_value::vectordata::formats::pnode::Comparand;

/// The CQL type a dataset bind type is stored and bound as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CqlType {
    /// `text`
    Text,
    /// `ascii`
    Ascii,
    /// `boolean`
    Boolean,
    /// `blob`
    Blob,
    /// `smallint`
    SmallInt,
    /// `int`
    Int,
    /// `bigint`
    BigInt,
    /// `float`
    Float,
    /// `double`
    Double,
    /// `decimal`
    Decimal,
    /// `varint`
    Varint,
    /// `timestamp`
    Timestamp,
    /// `timeuuid`
    TimeUuid,
    /// `uuid`
    Uuid,
}

impl CqlType {
    /// The CQL type for the bind type of a single value, or why it
    /// has none. A record's column, which may be a collection, is
    /// typed by [`super::fragment_collections::ColumnType::of`].
    ///
    /// Exhaustive with no wildcard arm: a bind type vectordata adds
    /// stops this compiling until it is given a column or a refusal.
    /// Three bind types have no faithful CQL column and get a stated
    /// one: a 16-bit float is stored as `float`, which holds every
    /// value it can take; a ULID is stored as the sixteen bytes it is;
    /// and a date, a time or an instant the dataset carries as text is
    /// stored as that text, since converting it would be this adapter
    /// deciding what the dataset meant.
    pub fn of(bind: &BindType) -> Result<CqlType, String> {
        Ok(match bind {
            BindType::Text => CqlType::Text,
            BindType::Ascii => CqlType::Ascii,
            BindType::Bool => CqlType::Boolean,
            BindType::Blob => CqlType::Blob,
            BindType::Int16 => CqlType::SmallInt,
            BindType::Int32 => CqlType::Int,
            BindType::Int64 => CqlType::BigInt,
            BindType::Float16 | BindType::Float32 => CqlType::Float,
            BindType::Float64 => CqlType::Double,
            BindType::Decimal => CqlType::Decimal,
            BindType::Varint => CqlType::Varint,
            BindType::Date | BindType::Time | BindType::TimestampText => CqlType::Text,
            BindType::TimestampMillis => CqlType::Timestamp,
            BindType::TimeUuid => CqlType::TimeUuid,
            BindType::Uuid => CqlType::Uuid,
            BindType::Ulid => CqlType::Blob,
            BindType::TimestampNanos => {
                return Err("an instant with nanoseconds has no CQL type that holds it".into());
            }
            BindType::Null => {
                return Err("its type is not established: the layout knows it only as null".into());
            }
            // A collection is a column type of its own
            // (`fragment_collections::ColumnType`); this table is for
            // one value.
            BindType::List(_) | BindType::Set(_) | BindType::Map(_, _) => {
                return Err("it is a collection, where a single value is needed".into());
            }
        })
    }

    /// The type's CQL keyword.
    pub fn name(self) -> &'static str {
        match self {
            CqlType::Text => "text",
            CqlType::Ascii => "ascii",
            CqlType::Boolean => "boolean",
            CqlType::Blob => "blob",
            CqlType::SmallInt => "smallint",
            CqlType::Int => "int",
            CqlType::BigInt => "bigint",
            CqlType::Float => "float",
            CqlType::Double => "double",
            CqlType::Decimal => "decimal",
            CqlType::Varint => "varint",
            CqlType::Timestamp => "timestamp",
            CqlType::TimeUuid => "timeuuid",
            CqlType::Uuid => "uuid",
        }
    }

    /// Whether a predicate comparand can be bound as this type. A
    /// comparand is an integer, a float, text, a boolean or bytes, and
    /// none of those is a decimal's scale and digits.
    pub fn takes_comparands(self) -> bool {
        !matches!(self, CqlType::Decimal)
    }
}

/// A value on its way to a driver, borrowed from the record it came
/// from. One variant per way a driver binds; each engine matches it
/// exhaustively.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bound<'a> {
    /// No value.
    Null,
    /// `boolean`
    Bool(bool),
    /// `smallint`
    SmallInt(i16),
    /// `int`
    Int(i32),
    /// `bigint`
    BigInt(i64),
    /// `float`
    Float(f32),
    /// `double`
    Double(f64),
    /// `text` or `ascii`
    Text(&'a str),
    /// `blob`
    Blob(&'a [u8]),
    /// `timestamp`, as milliseconds since the epoch.
    Timestamp(i64),
    /// `decimal`, as a scale and big-endian unscaled digits.
    Decimal {
        /// The power of ten the digits are divided by.
        scale: i32,
        /// The unscaled value, big-endian two's complement.
        unscaled: &'a [u8],
    },
    /// `varint`, as big-endian two's complement bytes.
    Varint(&'a [u8]),
    /// `uuid` or `timeuuid`, as its sixteen bytes.
    Uuid(&'a [u8]),
}

/// A record field as the value its column binds.
///
/// The field is read as the type its layout declared, through the
/// record view's own accessors, so nothing here knows the record's
/// byte layout. A field that holds no value of that type binds null:
/// that is what a null field is, and for a field the dataset declares
/// never null it does not arise.
pub fn bound_field<'f>(column: CqlType, field: &'f Field<'_>) -> Bound<'f> {
    let bound = match column {
        CqlType::Text | CqlType::Ascii => field.as_str().map(Bound::Text),
        CqlType::Boolean => field.as_bool().map(Bound::Bool),
        CqlType::Blob => field.as_bytes().map(Bound::Blob),
        CqlType::SmallInt => field.as_i64().map(|v| Bound::SmallInt(v as i16)),
        CqlType::Int => field.as_i64().map(|v| Bound::Int(v as i32)),
        CqlType::BigInt => field.as_i64().map(Bound::BigInt),
        CqlType::Float => field.as_f64().map(|v| Bound::Float(v as f32)),
        CqlType::Double => field.as_f64().map(Bound::Double),
        CqlType::Decimal => field
            .as_decimal()
            .map(|(scale, unscaled)| Bound::Decimal { scale, unscaled }),
        CqlType::Varint => field.as_bytes().map(Bound::Varint),
        CqlType::Timestamp => field.as_i64().map(Bound::Timestamp),
        CqlType::TimeUuid | CqlType::Uuid => field.as_bytes().map(Bound::Uuid),
    };
    bound.unwrap_or(Bound::Null)
}

/// A predicate comparand as the value its field's column binds.
///
/// The parameter has the type of the field the condition constrains,
/// so the comparand is converted to it. The error is for a pairing
/// with no conversion at all.
pub fn bound_comparand<'a>(column: CqlType, comparand: &'a Comparand) -> Result<Bound<'a>, String> {
    let no_conversion = || {
        Err(format!(
            "a {} comparand has no {} value",
            comparand_kind(comparand),
            column.name()
        ))
    };
    Ok(match (column, comparand) {
        (_, Comparand::Null) => Bound::Null,
        (CqlType::SmallInt, Comparand::Int(v)) => Bound::SmallInt(*v as i16),
        (CqlType::SmallInt, Comparand::Float(v)) => Bound::SmallInt(*v as i16),
        (CqlType::Int, Comparand::Int(v)) => Bound::Int(*v as i32),
        (CqlType::Int, Comparand::Float(v)) => Bound::Int(*v as i32),
        (CqlType::BigInt, Comparand::Int(v)) => Bound::BigInt(*v),
        (CqlType::BigInt, Comparand::Float(v)) => Bound::BigInt(*v as i64),
        (CqlType::Timestamp, Comparand::Int(v)) => Bound::Timestamp(*v),
        (CqlType::Timestamp, Comparand::Float(v)) => Bound::Timestamp(*v as i64),
        (CqlType::Float, Comparand::Float(v)) => Bound::Float(*v as f32),
        (CqlType::Float, Comparand::Int(v)) => Bound::Float(*v as f32),
        (CqlType::Double, Comparand::Float(v)) => Bound::Double(*v),
        (CqlType::Double, Comparand::Int(v)) => Bound::Double(*v as f64),
        (CqlType::Text | CqlType::Ascii, Comparand::Text(s)) => Bound::Text(s),
        (CqlType::Boolean, Comparand::Bool(b)) => Bound::Bool(*b),
        (CqlType::Blob, Comparand::Bytes(b)) => Bound::Blob(b),
        (CqlType::Varint, Comparand::Bytes(b)) => Bound::Varint(b),
        (CqlType::TimeUuid | CqlType::Uuid, Comparand::Bytes(b)) => Bound::Uuid(b),
        (
            CqlType::SmallInt
            | CqlType::Int
            | CqlType::BigInt
            | CqlType::Timestamp
            | CqlType::Float
            | CqlType::Double
            | CqlType::Text
            | CqlType::Ascii
            | CqlType::Boolean
            | CqlType::Blob
            | CqlType::Varint
            | CqlType::TimeUuid
            | CqlType::Uuid
            | CqlType::Decimal,
            _,
        ) => return no_conversion(),
    })
}

fn comparand_kind(comparand: &Comparand) -> &'static str {
    match comparand {
        Comparand::Int(_) => "integer",
        Comparand::Float(_) => "float",
        Comparand::Text(_) => "text",
        Comparand::Bool(_) => "boolean",
        Comparand::Bytes(_) => "bytes",
        Comparand::Null => "null",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comparand_binds_as_its_fields_type() {
        // The comparand says integer; the field says what width.
        let seven = Comparand::Int(7);
        assert_eq!(
            bound_comparand(CqlType::SmallInt, &seven),
            Ok(Bound::SmallInt(7))
        );
        assert_eq!(bound_comparand(CqlType::Int, &seven), Ok(Bound::Int(7)));
        assert_eq!(
            bound_comparand(CqlType::BigInt, &seven),
            Ok(Bound::BigInt(7))
        );
        assert_eq!(
            bound_comparand(CqlType::Double, &seven),
            Ok(Bound::Double(7.0))
        );
        assert_eq!(
            bound_comparand(CqlType::Timestamp, &seven),
            Ok(Bound::Timestamp(7))
        );
        let text = Comparand::Text("en".into());
        assert_eq!(bound_comparand(CqlType::Text, &text), Ok(Bound::Text("en")));
        assert_eq!(
            bound_comparand(CqlType::Boolean, &Comparand::Bool(true)),
            Ok(Bound::Bool(true))
        );
        assert_eq!(
            bound_comparand(CqlType::Int, &Comparand::Null),
            Ok(Bound::Null)
        );
    }

    #[test]
    fn a_pairing_with_no_conversion_is_an_error() {
        let err = bound_comparand(CqlType::Int, &Comparand::Text("x".into())).unwrap_err();
        assert_eq!(err, "a text comparand has no int value");
        assert!(bound_comparand(CqlType::Text, &Comparand::Int(1)).is_err());
        assert!(bound_comparand(CqlType::Decimal, &Comparand::Int(1)).is_err());
        assert!(!CqlType::Decimal.takes_comparands());
        assert!(CqlType::Int.takes_comparands());
    }
}
