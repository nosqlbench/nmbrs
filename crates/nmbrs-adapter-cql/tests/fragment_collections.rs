// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A record with collection fields, from its layout to its bound
//! values (SRD-115 §4.2, §7 V-12).
//!
//! No published dataset this crate is tested against has a collection
//! field, so the record here is written with the dataset layer's own
//! types: a node, its bytes, the layout those bytes state and the
//! binder over that layout. That is every piece a record fragment
//! holds but the facet the bytes are read from.

use nmbrs_adapter_cql::common::fragment::{Bound, CqlType};
use nmbrs_adapter_cql::common::fragment_collections::{Collection, ColumnType};
use nmbrs_adapter_cql::common::fragment_plan::{Sink, bind_record, record_columns};
use nmbrs_adapter_cql::common::fragment_syntax;
use polydat::ast::Value;
use polydat::dataset_value::vectordata::binding::{Binder, Layout, LayoutSource};
use polydat::dataset_value::vectordata::formats::mnode::{MNode, MValue};

/// What a record was bound with, by position.
#[derive(Default)]
struct Recorded(Vec<(usize, String)>);

impl Sink for Recorded {
    fn wire(&mut self, position: usize, name: &str, _: &Value) -> Result<(), String> {
        Err(format!("a record binds no wire ({name} at {position})"))
    }
    fn bound(&mut self, position: usize, value: Bound<'_>) -> Result<(), String> {
        self.0.push((position, format!("{value:?}")));
        Ok(())
    }
    fn collection(&mut self, position: usize, value: Collection<'_>) -> Result<(), String> {
        self.0.push((position, format!("{value:?}")));
        Ok(())
    }
}

fn text(s: &str) -> MValue {
    MValue::Text(s.into())
}

/// A record with a single-valued field on each side of three
/// collections, so a position that slipped would show.
fn record(tags: Vec<MValue>, years: Vec<MValue>, scores: Vec<(MValue, MValue)>) -> Vec<u8> {
    let mut node = MNode::new();
    node.insert("title".into(), text("a title"));
    node.insert("tags".into(), MValue::List(tags));
    node.insert("years".into(), MValue::Set(years));
    node.insert("scores".into(), MValue::TypedMap(scores));
    node.insert("pages".into(), MValue::Int32(12));
    node.to_bytes()
}

fn full_record() -> Vec<u8> {
    record(
        vec![text("x"), text("y")],
        vec![MValue::Int32(1999), MValue::Int32(2004)],
        vec![(text("en"), MValue::Float(0.5))],
    )
}

fn layout_of(bytes: &[u8]) -> Layout {
    Layout::from_exemplar(bytes, LayoutSource::FirstRecord).expect("a layout")
}

#[test]
fn a_layout_with_collections_has_collection_columns() {
    let layout = layout_of(&full_record());
    let columns = record_columns(layout.names(), layout.types()).expect("every field has a type");
    assert_eq!(
        columns,
        [
            ColumnType::One(CqlType::Text),
            ColumnType::List(CqlType::Text),
            ColumnType::Set(CqlType::Int),
            ColumnType::Map(CqlType::Text, CqlType::Double),
            ColumnType::One(CqlType::Int),
        ]
    );
    assert_eq!(
        fragment_syntax::columns(layout.names(), layout.types()).unwrap(),
        "title text, tags list<text>, years set<int>, scores map<text, double>, pages int"
    );
}

/// A collection that is empty in the layout's exemplar states no
/// element type, and is refused from the layout alone, by name.
#[test]
fn a_collection_with_no_stated_element_is_refused_from_the_layout() {
    let layout = layout_of(&record(vec![], vec![MValue::Int32(1)], vec![]));
    assert_eq!(layout.unproven(), ["tags", "scores"]);
    let err = record_columns(layout.names(), layout.types()).unwrap_err();
    assert!(err.starts_with("2 of 5 fields have no CQL type: "), "{err}");
    assert!(
        err.contains("`tags`: its element type is not established"),
        "{err}"
    );
    assert!(
        err.contains("`scores`: its key type is not established"),
        "{err}"
    );
    assert!(fragment_syntax::columns(layout.names(), layout.types()).is_err());
}

#[test]
fn a_record_binds_its_collections_between_its_single_values() {
    let bytes = full_record();
    let layout = layout_of(&bytes);
    let columns = record_columns(layout.names(), layout.types()).unwrap();
    let binder = Binder::all(&layout);

    let mut sink = Recorded::default();
    // Position 3: as if three parameters came before the record's.
    bind_record(&columns, &binder, &bytes, 3, &mut sink).expect("the record binds");
    sink.0.sort();
    assert_eq!(
        sink.0,
        [
            (3, r#"Text("a title")"#.to_string()),
            (4, r#"List([Text("x"), Text("y")])"#.to_string()),
            (5, "Set([Int(1999), Int(2004)])".to_string()),
            (6, r#"Map([(Text("en"), Double(0.5))])"#.to_string()),
            (7, "Int(12)".to_string()),
        ]
    );
}

/// A later record may hold an empty collection or none at all: the
/// type came from the layout, so it binds as empty or as null.
#[test]
fn an_empty_or_absent_collection_binds_as_empty_or_null() {
    let layout = layout_of(&full_record());
    let columns = record_columns(layout.names(), layout.types()).unwrap();
    let binder = Binder::all(&layout);

    let mut node = MNode::new();
    node.insert("title".into(), text("another"));
    node.insert("tags".into(), MValue::List(vec![]));
    node.insert("years".into(), MValue::Null);
    node.insert("scores".into(), MValue::TypedMap(vec![]));
    node.insert("pages".into(), MValue::Int32(1));
    let bytes = node.to_bytes();

    let mut sink = Recorded::default();
    bind_record(&columns, &binder, &bytes, 0, &mut sink).expect("the record binds");
    sink.0.sort();
    let bound: Vec<&str> = sink.0.iter().map(|(_, value)| value.as_str()).collect();
    assert_eq!(
        bound,
        [
            r#"Text("another")"#,
            "List([])",
            "Null",
            "Map([])",
            "Int(1)"
        ]
    );
}

/// An element with no conversion to its column's element type is an
/// error naming what it is and what the column takes.
#[test]
fn an_element_with_no_conversion_fails_the_bind() {
    let layout = layout_of(&full_record());
    let columns = record_columns(layout.names(), layout.types()).unwrap();
    let binder = Binder::all(&layout);
    let bytes = record(
        vec![MValue::Int32(7)],
        vec![MValue::Int32(1)],
        vec![(text("en"), MValue::Float(0.5))],
    );
    let err = bind_record(&columns, &binder, &bytes, 0, &mut Recorded::default()).unwrap_err();
    assert_eq!(err, "a int32 has no text value");
}
