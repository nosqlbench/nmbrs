// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Collection fields of a dataset record as CQL collections
//! (SRD-115 §4.2, §7 V-12).
//!
//! A record field that holds a list, a set or a map is stored in a
//! `list<…>`, `set<…>` or `map<…, …>` column of single values.
//! [`ColumnType`] is the type of a record's column, single or
//! collection, read from the layout before any record. [`Collection`]
//! is a collection's elements on their way to a driver.
//!
//! The record view a binder hands over reads single values only, so a
//! collection's elements are read from the record decoded to its node
//! form by the dataset layer's own decoder. That decodes the whole
//! record, so only a record whose layout has a collection field pays
//! for it; every single-valued field still binds from the borrowed
//! view.
//!
//! Nothing is checked per record (SRD-115 D-11): the layout states the
//! element type, and an element is converted to it. An element with no
//! conversion to its column's type is an error because there is
//! nothing to bind.

use polydat::dataset_value::vectordata::binding::BindType;
use polydat::dataset_value::vectordata::formats::mnode::{MNode, MValue};

use super::fragment::{Bound, CqlType};

/// The CQL type of a record's column: one value, or a collection of
/// single values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    /// A single value.
    One(CqlType),
    /// `list<element>`
    List(CqlType),
    /// `set<element>`
    Set(CqlType),
    /// `map<key, value>`
    Map(CqlType, CqlType),
}

impl ColumnType {
    /// The column type for a record field's bind type, or why it has
    /// none.
    ///
    /// A collection needs its element type from the layout. One whose
    /// exemplar is empty or holds elements of more than one type has
    /// none stated and is refused here, when the statement is built,
    /// with no record read. A collection of collections is refused
    /// too: CQL nests one only frozen, which is a different column.
    pub fn of(bind: &BindType) -> Result<ColumnType, String> {
        Ok(match bind {
            BindType::List(element) => ColumnType::List(element_type(element, "element")?),
            BindType::Set(element) => ColumnType::Set(element_type(element, "element")?),
            BindType::Map(key, value) => {
                ColumnType::Map(element_type(key, "key")?, element_type(value, "value")?)
            }
            single => ColumnType::One(CqlType::of(single)?),
        })
    }

    /// The type as CQL writes it.
    pub fn name(self) -> String {
        match self {
            ColumnType::One(single) => single.name().to_string(),
            ColumnType::List(element) => format!("list<{}>", element.name()),
            ColumnType::Set(element) => format!("set<{}>", element.name()),
            ColumnType::Map(key, value) => format!("map<{}, {}>", key.name(), value.name()),
        }
    }

    /// Whether the column holds a collection.
    pub fn is_collection(self) -> bool {
        !matches!(self, ColumnType::One(_))
    }
}

fn element_type(stated: &Option<Box<BindType>>, role: &str) -> Result<CqlType, String> {
    let Some(bind) = stated else {
        return Err(format!(
            "its {role} type is not established: the layout's exemplar holds no {role}, or \
             {role}s of more than one type"
        ));
    };
    CqlType::of(bind).map_err(|why| format!("its {role}: {why}"))
}

/// A collection's elements on their way to a driver, borrowed from the
/// decoded record. Each engine matches it exhaustively.
#[derive(Debug, Clone, PartialEq)]
pub enum Collection<'a> {
    /// A `list`, in stored order.
    List(Vec<Bound<'a>>),
    /// A `set`, in stored order.
    Set(Vec<Bound<'a>>),
    /// A `map`, as key and value pairs in stored order.
    Map(Vec<(Bound<'a>, Bound<'a>)>),
}

/// A record decoded to its node form, for a layout that has a
/// collection field.
pub fn decode(record: &[u8]) -> Result<MNode, String> {
    MNode::from_bytes(record).map_err(|e| e.to_string())
}

/// The collection a decoded field holds, as its column binds it, or
/// `None` for a field that holds no value.
///
/// `column` is a collection type. A list column takes a list or an
/// array; a map column takes either map encoding, a record-shaped map
/// being keyed by its field names.
pub fn collection<'v>(
    column: ColumnType,
    value: &'v MValue,
) -> Result<Option<Collection<'v>>, String> {
    if matches!(value, MValue::Null) {
        return Ok(None);
    }
    let elements = |element: CqlType, items: &'v [MValue]| -> Result<Vec<Bound<'v>>, String> {
        items
            .iter()
            .map(|item| bound_value(element, item))
            .collect()
    };
    Ok(Some(match (column, value) {
        (ColumnType::List(element), MValue::List(items) | MValue::Array(_, items)) => {
            Collection::List(elements(element, items)?)
        }
        (ColumnType::Set(element), MValue::Set(items)) => {
            Collection::Set(elements(element, items)?)
        }
        (ColumnType::Map(key, value_type), MValue::TypedMap(entries)) => Collection::Map(
            entries
                .iter()
                .map(|(k, v)| Ok((bound_value(key, k)?, bound_value(value_type, v)?)))
                .collect::<Result<_, String>>()?,
        ),
        (ColumnType::Map(key, value_type), MValue::Map(node)) => {
            if !matches!(key, CqlType::Text | CqlType::Ascii) {
                return Err(format!(
                    "a map keyed by field names has no {} keys",
                    key.name()
                ));
            }
            Collection::Map(
                node.fields
                    .iter()
                    .map(|(k, v)| Ok((Bound::Text(k.as_str()), bound_value(value_type, v)?)))
                    .collect::<Result<_, String>>()?,
            )
        }
        (column, other) => {
            return Err(format!("a {} holds no {}", kind(other), column.name()));
        }
    }))
}

/// One decoded value as the value a column of type `column` binds.
///
/// The counterpart of [`super::fragment::bound_field`] for a value
/// read from the decoded record: the same conversions, from the node
/// form's variants.
pub fn bound_value(column: CqlType, value: &MValue) -> Result<Bound<'_>, String> {
    let bound = match (column, value) {
        (_, MValue::Null) => Some(Bound::Null),
        (
            CqlType::Text | CqlType::Ascii,
            MValue::Text(s)
            | MValue::TextValidated(s)
            | MValue::Ascii(s)
            | MValue::EnumStr(s)
            | MValue::Date(s)
            | MValue::Time(s)
            | MValue::DateTime(s),
        ) => Some(Bound::Text(s)),
        (CqlType::Boolean, MValue::Bool(b)) => Some(Bound::Bool(*b)),
        (CqlType::Blob, MValue::Bytes(b)) => Some(Bound::Blob(b)),
        (CqlType::Blob, MValue::Ulid(b)) => Some(Bound::Blob(b)),
        (CqlType::SmallInt, _) => integer(value).map(|v| Bound::SmallInt(v as i16)),
        (CqlType::Int, _) => integer(value).map(|v| Bound::Int(v as i32)),
        (CqlType::BigInt, _) => integer(value).map(Bound::BigInt),
        (CqlType::Timestamp, MValue::Millis(v)) => Some(Bound::Timestamp(*v)),
        (CqlType::Float, _) => float(value).map(|v| Bound::Float(v as f32)),
        (CqlType::Double, _) => float(value).map(Bound::Double),
        (CqlType::Decimal, MValue::Decimal { scale, unscaled }) => Some(Bound::Decimal {
            scale: *scale,
            unscaled,
        }),
        (CqlType::Varint, MValue::Varint(b)) => Some(Bound::Varint(b)),
        (CqlType::TimeUuid | CqlType::Uuid, MValue::UuidV1(b) | MValue::UuidV7(b)) => {
            Some(Bound::Uuid(b))
        }
        _ => None,
    };
    bound.ok_or_else(|| format!("a {} has no {} value", kind(value), column.name()))
}

fn integer(value: &MValue) -> Option<i64> {
    match value {
        MValue::Int(v) => Some(*v),
        MValue::Int32(v) | MValue::EnumOrd(v) => Some(i64::from(*v)),
        MValue::Short(v) => Some(i64::from(*v)),
        _ => None,
    }
}

fn float(value: &MValue) -> Option<f64> {
    match value {
        MValue::Float(v) => Some(*v),
        MValue::Float32(v) => Some(f64::from(*v)),
        // The node form holds a 16-bit float as its bits.
        MValue::Half(bits) => Some(half::f16::from_bits(*bits).to_f64()),
        _ => None,
    }
}

fn kind(value: &MValue) -> String {
    format!("{:?}", value.tag()).to_ascii_lowercase()
}

/// A record with collection fields for the engines' live tests: its
/// bytes, the column type of each field, and the binder over its
/// layout.
#[cfg(test)]
pub(crate) mod testing {
    use polydat::dataset_value::vectordata::binding::{Binder, Layout, LayoutSource};

    use super::{ColumnType, MNode, MValue};

    /// The table the record is written to, in `keyspace`.
    pub(crate) const COLUMNS: &str = "id text PRIMARY KEY, tags list<text>, years set<int>, \
                                      scores map<text, double>, prices list<decimal>";

    /// `id`, `tags`, `years`, `scores`, `prices`, as [`COLUMNS`] types them.
    pub(crate) fn record(id: &str) -> (Vec<u8>, Vec<ColumnType>, Binder) {
        let text = |s: &str| MValue::Text(s.into());
        let mut node = MNode::new();
        node.insert("id".into(), text(id));
        node.insert("tags".into(), MValue::List(vec![text("x"), text("y")]));
        node.insert(
            "years".into(),
            MValue::Set(vec![MValue::Int32(1999), MValue::Int32(2004)]),
        );
        node.insert(
            "scores".into(),
            MValue::TypedMap(vec![(text("en"), MValue::Float(0.5))]),
        );
        // 150 at scale 2: 1.50.
        node.insert(
            "prices".into(),
            MValue::List(vec![MValue::Decimal {
                scale: 2,
                unscaled: vec![0x00, 0x96],
            }]),
        );
        let bytes = node.to_bytes();
        let layout = Layout::from_exemplar(&bytes, LayoutSource::FirstRecord).expect("a layout");
        let columns = crate::common::fragment_plan::record_columns(layout.names(), layout.types())
            .expect("every field has a column type");
        (bytes, columns, Binder::all(&layout))
    }

    /// What `SELECT JSON` returns for [`record`], in each part.
    pub(crate) const JSON_PARTS: [&str; 4] = [
        r#""tags": ["x", "y"]"#,
        r#""years": [1999, 2004]"#,
        r#""scores": {"en": 0.5}"#,
        r#""prices": [1.50]"#,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stated(bind: BindType) -> Option<Box<BindType>> {
        Some(Box::new(bind))
    }

    #[test]
    fn a_collection_field_has_a_collection_column() {
        let list = ColumnType::of(&BindType::List(stated(BindType::Text))).unwrap();
        assert_eq!(list, ColumnType::List(CqlType::Text));
        assert_eq!(list.name(), "list<text>");
        let set = ColumnType::of(&BindType::Set(stated(BindType::Int32))).unwrap();
        assert_eq!(set.name(), "set<int>");
        let map = ColumnType::of(&BindType::Map(
            stated(BindType::Text),
            stated(BindType::Float64),
        ))
        .unwrap();
        assert_eq!(map.name(), "map<text, double>");
        assert_eq!(
            ColumnType::of(&BindType::Int64),
            Ok(ColumnType::One(CqlType::BigInt))
        );
        assert!(map.is_collection() && !ColumnType::One(CqlType::Int).is_collection());
    }

    #[test]
    fn a_collection_with_no_stated_element_type_is_refused() {
        let err = ColumnType::of(&BindType::List(None)).unwrap_err();
        assert!(err.contains("element type is not established"), "{err}");
        let err = ColumnType::of(&BindType::Map(stated(BindType::Text), None)).unwrap_err();
        assert!(err.contains("value type is not established"), "{err}");
        let nested = BindType::List(stated(BindType::List(stated(BindType::Text))));
        let err = ColumnType::of(&nested).unwrap_err();
        assert!(err.starts_with("its element: "), "{err}");
    }

    #[test]
    fn elements_bind_as_the_columns_element_type() {
        let tags = MValue::List(vec![MValue::Text("a".into()), MValue::Text("b".into())]);
        assert_eq!(
            collection(ColumnType::List(CqlType::Text), &tags),
            Ok(Some(Collection::List(vec![
                Bound::Text("a"),
                Bound::Text("b")
            ])))
        );
        // The layout says the width; the node form says only integer.
        let years = MValue::Set(vec![MValue::Int32(1999), MValue::Int32(2004)]);
        assert_eq!(
            collection(ColumnType::Set(CqlType::SmallInt), &years),
            Ok(Some(Collection::Set(vec![
                Bound::SmallInt(1999),
                Bound::SmallInt(2004)
            ])))
        );
        let halves = MValue::List(vec![MValue::Half(half::f16::from_f32(0.5).to_bits())]);
        assert_eq!(
            collection(ColumnType::List(CqlType::Float), &halves),
            Ok(Some(Collection::List(vec![Bound::Float(0.5)])))
        );
        assert_eq!(
            collection(ColumnType::List(CqlType::Text), &MValue::Null),
            Ok(None)
        );
    }

    #[test]
    fn both_map_encodings_bind_as_pairs() {
        let typed = MValue::TypedMap(vec![(MValue::Int(1), MValue::Text("one".into()))]);
        assert_eq!(
            collection(ColumnType::Map(CqlType::BigInt, CqlType::Text), &typed),
            Ok(Some(Collection::Map(vec![(
                Bound::BigInt(1),
                Bound::Text("one")
            )])))
        );
        let mut node = MNode::new();
        node.insert("en".into(), MValue::Float(0.25));
        let by_name = MValue::Map(node);
        assert_eq!(
            collection(ColumnType::Map(CqlType::Text, CqlType::Double), &by_name),
            Ok(Some(Collection::Map(vec![(
                Bound::Text("en"),
                Bound::Double(0.25)
            )])))
        );
    }

    #[test]
    fn a_value_with_no_conversion_is_an_error() {
        let mixed = MValue::List(vec![MValue::Text("a".into())]);
        let err = collection(ColumnType::List(CqlType::Int), &mixed).unwrap_err();
        assert_eq!(err, "a text has no int value");
        let err = collection(ColumnType::Set(CqlType::Text), &mixed).unwrap_err();
        assert_eq!(err, "a list holds no set<text>");
    }
}
