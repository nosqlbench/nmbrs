// SPDX-License-Identifier: Apache-2.0

//! A Bolt result as an nmbrs result body.
//!
//! The body is the result's records as a JSON array of objects keyed
//! by field name, the shape every row-returning nmbrs adapter gives a
//! `verify:` block: `field: pk` reads the first record's `pk`, and
//! `min_rows` counts records.
//!
//! Graph values become JSON objects:
//!
//! | Bolt value | JSON |
//! |---|---|
//! | Node | `{"labels": [...], "properties": {...}, "element_id": "..."}` |
//! | Relationship | `{"type": "...", "properties": {...}, "element_id", "start_element_id", "end_element_id"}` |
//! | Path | `{"nodes": [...], "relationships": [...]}`, relationships oriented as the path walks them |
//! | other structures (temporal, spatial) | `{"$type": "<name>", "fields": [...]}` |
//!
//! Bolt 4.4 identifies nodes and relationships by integer id and has
//! no element id; the integer id is given as `id` in both versions.
//! A float that JSON cannot hold (NaN, ±infinity) is written as the
//! string `"NaN"`, `"inf"` or `"-inf"`; bytes as an array of numbers.

use std::any::Any;

use nmbrs_runtime::adapter::ResultBody;
use serde_json::{Map, Number, Value as Json};

use crate::packstream::PackValue;

/// The records of one Bolt result.
#[derive(Debug, Clone)]
pub struct BoltRows {
    pub fields: Vec<String>,
    pub rows: Vec<Map<String, Json>>,
    /// Bytes of the RECORD messages the result arrived in.
    pub bytes: u64,
}

impl ResultBody for BoltRows {
    fn to_json(&self) -> Json {
        Json::Array(self.rows.iter().cloned().map(Json::Object).collect())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn element_count(&self) -> u64 {
        self.rows.len() as u64
    }
    fn byte_count(&self) -> Option<u64> {
        Some(self.bytes)
    }
}

impl BoltRows {
    /// Build the body from a result's field names and records. A
    /// structure that claims to be a node, relationship or path but has
    /// the wrong fields is an error, not a guess.
    pub fn from_records(
        fields: Vec<String>,
        records: Vec<Vec<PackValue>>,
        bytes: u64,
    ) -> Result<BoltRows, String> {
        let rows = records
            .into_iter()
            .map(|values| {
                fields
                    .iter()
                    .cloned()
                    .zip(values)
                    .map(|(name, value)| Ok((name, to_json(value)?)))
                    .collect::<Result<Map<String, Json>, String>>()
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(BoltRows {
            fields,
            rows,
            bytes,
        })
    }
}

const NODE: u8 = 0x4E;
const RELATIONSHIP: u8 = 0x52;
const UNBOUND_RELATIONSHIP: u8 = 0x72;
const PATH: u8 = 0x50;

fn struct_name(tag: u8) -> Option<&'static str> {
    Some(match tag {
        0x44 => "Date",
        0x54 => "Time",
        0x74 => "LocalTime",
        0x49 | 0x46 => "DateTime",
        0x69 | 0x66 => "DateTimeZoneId",
        0x64 => "LocalDateTime",
        0x45 => "Duration",
        0x58 => "Point2D",
        0x59 => "Point3D",
        _ => return None,
    })
}

/// Convert one value. Recursion follows the value's nesting, which the
/// decoder already bounded at [`crate::packstream::MAX_DEPTH`].
pub fn to_json(value: PackValue) -> Result<Json, String> {
    Ok(match value {
        PackValue::Null => Json::Null,
        PackValue::Bool(b) => Json::Bool(b),
        PackValue::Int(i) => Json::Number(i.into()),
        PackValue::Float(f) => match Number::from_f64(f) {
            Some(n) => Json::Number(n),
            None if f.is_nan() => Json::String("NaN".into()),
            None if f > 0.0 => Json::String("inf".into()),
            None => Json::String("-inf".into()),
        },
        PackValue::Bytes(b) => Json::Array(b.into_iter().map(|x| Json::Number(x.into())).collect()),
        PackValue::String(s) => Json::String(s),
        PackValue::List(items) => {
            Json::Array(items.into_iter().map(to_json).collect::<Result<_, _>>()?)
        }
        PackValue::Map(entries) => Json::Object(map_to_json(entries)?),
        PackValue::Struct { tag, fields } => struct_to_json(tag, fields)?,
    })
}

fn map_to_json(entries: Vec<(String, PackValue)>) -> Result<Map<String, Json>, String> {
    entries
        .into_iter()
        .map(|(k, v)| Ok((k, to_json(v)?)))
        .collect()
}

fn struct_to_json(tag: u8, fields: Vec<PackValue>) -> Result<Json, String> {
    match tag {
        NODE => node(fields),
        RELATIONSHIP => relationship(fields),
        UNBOUND_RELATIONSHIP => unbound_relationship(fields),
        PATH => path(fields),
        _ => {
            let mut out = Map::new();
            let name = struct_name(tag)
                .map(str::to_string)
                .unwrap_or_else(|| format!("0x{tag:02X}"));
            out.insert("$type".into(), Json::String(name));
            out.insert(
                "fields".into(),
                Json::Array(fields.into_iter().map(to_json).collect::<Result<_, _>>()?),
            );
            Ok(Json::Object(out))
        }
    }
}

fn shape_error(what: &str, fields: &[PackValue]) -> String {
    let types: Vec<&str> = fields.iter().map(PackValue::type_name).collect();
    format!("a {what} structure with fields {types:?} does not match Bolt 4.4 or 5.x")
}

/// Node: `id, labels, properties` (4.4) `, element_id` (5.x).
fn node(fields: Vec<PackValue>) -> Result<Json, String> {
    let err = shape_error("node", &fields);
    let mut it = fields.into_iter();
    let (Some(PackValue::Int(id)), Some(PackValue::List(labels)), Some(PackValue::Map(props))) =
        (it.next(), it.next(), it.next())
    else {
        return Err(err);
    };
    let mut out = Map::new();
    out.insert("id".into(), Json::Number(id.into()));
    let labels = labels
        .into_iter()
        .map(|l| match l {
            PackValue::String(s) => Ok(Json::String(s)),
            _ => Err(err.clone()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    out.insert("labels".into(), Json::Array(labels));
    out.insert("properties".into(), Json::Object(map_to_json(props)?));
    match it.next() {
        Some(PackValue::String(e)) => {
            out.insert("element_id".into(), Json::String(e));
        }
        None => {}
        Some(_) => return Err(err),
    }
    if it.next().is_some() {
        return Err(err);
    }
    Ok(Json::Object(out))
}

/// Relationship: `id, start, end, type, properties` (4.4)
/// `, element_id, start_element_id, end_element_id` (5.x).
fn relationship(fields: Vec<PackValue>) -> Result<Json, String> {
    let err = shape_error("relationship", &fields);
    let n = fields.len();
    if n != 5 && n != 8 {
        return Err(err);
    }
    let mut it = fields.into_iter();
    let (
        Some(PackValue::Int(id)),
        Some(PackValue::Int(start)),
        Some(PackValue::Int(end)),
        Some(PackValue::String(kind)),
        Some(PackValue::Map(props)),
    ) = (it.next(), it.next(), it.next(), it.next(), it.next())
    else {
        return Err(err);
    };
    let mut out = Map::new();
    out.insert("id".into(), Json::Number(id.into()));
    out.insert("start".into(), Json::Number(start.into()));
    out.insert("end".into(), Json::Number(end.into()));
    out.insert("type".into(), Json::String(kind));
    out.insert("properties".into(), Json::Object(map_to_json(props)?));
    for key in ["element_id", "start_element_id", "end_element_id"] {
        match it.next() {
            Some(PackValue::String(s)) => {
                out.insert(key.into(), Json::String(s));
            }
            None => break,
            Some(_) => return Err(err),
        }
    }
    Ok(Json::Object(out))
}

/// Unbound relationship (inside a path): `id, type, properties` (4.4)
/// `, element_id` (5.x).
fn unbound_relationship(fields: Vec<PackValue>) -> Result<Json, String> {
    let err = shape_error("path relationship", &fields);
    let n = fields.len();
    if n != 3 && n != 4 {
        return Err(err);
    }
    let mut it = fields.into_iter();
    let (Some(PackValue::Int(id)), Some(PackValue::String(kind)), Some(PackValue::Map(props))) =
        (it.next(), it.next(), it.next())
    else {
        return Err(err);
    };
    let mut out = Map::new();
    out.insert("id".into(), Json::Number(id.into()));
    out.insert("type".into(), Json::String(kind));
    out.insert("properties".into(), Json::Object(map_to_json(props)?));
    match it.next() {
        Some(PackValue::String(s)) => {
            out.insert("element_id".into(), Json::String(s));
        }
        None => {}
        Some(_) => return Err(err),
    }
    Ok(Json::Object(out))
}

/// Path: `nodes, relationships, indices`. The indices walk the path:
/// pairs of (relationship, node), where relationship index `i > 0` is
/// relationship `i - 1` traversed forward and `i < 0` is relationship
/// `-i - 1` traversed backward.
fn path(fields: Vec<PackValue>) -> Result<Json, String> {
    let err = shape_error("path", &fields);
    let mut it = fields.into_iter();
    let (
        Some(PackValue::List(nodes)),
        Some(PackValue::List(rels)),
        Some(PackValue::List(indices)),
        None,
    ) = (it.next(), it.next(), it.next(), it.next())
    else {
        return Err(err);
    };
    let nodes: Vec<Json> = nodes.into_iter().map(to_json).collect::<Result<_, _>>()?;
    let rels: Vec<Json> = rels.into_iter().map(to_json).collect::<Result<_, _>>()?;
    let indices: Vec<i64> = indices
        .into_iter()
        .map(|i| match i {
            PackValue::Int(i) => Ok(i),
            _ => Err(err.clone()),
        })
        .collect::<Result<_, _>>()?;
    if !indices.len().is_multiple_of(2) || nodes.is_empty() {
        return Err(err);
    }
    let mut walked_nodes = vec![nodes[0].clone()];
    let mut walked_rels = Vec::with_capacity(indices.len() / 2);
    for pair in indices.chunks(2) {
        let (r, n) = (pair[0], pair[1]);
        let rel_index = r.unsigned_abs() as usize;
        if r == 0 || rel_index > rels.len() || n < 0 || n as usize >= nodes.len() {
            return Err(format!("path index pair {pair:?} is out of range"));
        }
        let mut rel = rels[rel_index - 1].clone();
        if let Json::Object(o) = &mut rel {
            o.insert("forward".into(), Json::Bool(r > 0));
        }
        walked_rels.push(rel);
        walked_nodes.push(nodes[n as usize].clone());
    }
    let mut out = Map::new();
    out.insert("nodes".into(), Json::Array(walked_nodes));
    out.insert("relationships".into(), Json::Array(walked_rels));
    Ok(Json::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn s(v: &str) -> PackValue {
        PackValue::String(v.into())
    }

    fn node5(id: i64, label: &str, pk: i64) -> PackValue {
        PackValue::Struct {
            tag: NODE,
            fields: vec![
                PackValue::Int(id),
                PackValue::List(vec![s(label)]),
                PackValue::Map(vec![("pk".into(), PackValue::Int(pk))]),
                s(&format!("e{id}")),
            ],
        }
    }

    #[test]
    fn records_become_objects_keyed_by_field() {
        let body = BoltRows::from_records(
            vec!["pk".into(), "payload".into()],
            vec![
                vec![PackValue::Int(1), s("a")],
                vec![PackValue::Int(2), PackValue::Null],
            ],
            10,
        )
        .unwrap();
        assert_eq!(body.element_count(), 2);
        assert_eq!(body.byte_count(), Some(10));
        assert_eq!(
            body.to_json(),
            json!([{"pk": 1, "payload": "a"}, {"pk": 2, "payload": null}])
        );
    }

    #[test]
    fn nodes_decode_in_both_versions() {
        assert_eq!(
            to_json(node5(3, "R", 7)).unwrap(),
            json!({"id": 3, "labels": ["R"], "properties": {"pk": 7}, "element_id": "e3"})
        );
        let v4 = PackValue::Struct {
            tag: NODE,
            fields: vec![
                PackValue::Int(3),
                PackValue::List(vec![]),
                PackValue::Map(vec![]),
            ],
        };
        assert_eq!(
            to_json(v4).unwrap(),
            json!({"id": 3, "labels": [], "properties": {}})
        );
    }

    #[test]
    fn a_malformed_node_is_refused() {
        let bad = PackValue::Struct {
            tag: NODE,
            fields: vec![s("x")],
        };
        assert!(to_json(bad).unwrap_err().contains("node"));
    }

    #[test]
    fn a_path_walks_its_relationships_in_order() {
        let rel = PackValue::Struct {
            tag: UNBOUND_RELATIONSHIP,
            fields: vec![
                PackValue::Int(9),
                s("NEXT"),
                PackValue::Map(vec![]),
                s("r9"),
            ],
        };
        let path = PackValue::Struct {
            tag: PATH,
            fields: vec![
                PackValue::List(vec![node5(1, "R", 1), node5(2, "R", 2)]),
                PackValue::List(vec![rel]),
                // (1)-[NEXT]->(2)<-[NEXT]-(1)
                PackValue::List(vec![
                    PackValue::Int(1),
                    PackValue::Int(1),
                    PackValue::Int(-1),
                    PackValue::Int(0),
                ]),
            ],
        };
        let j = to_json(path).unwrap();
        assert_eq!(j["nodes"].as_array().unwrap().len(), 3);
        assert_eq!(j["relationships"][0]["forward"], json!(true));
        assert_eq!(j["relationships"][1]["forward"], json!(false));
        assert_eq!(j["nodes"][2]["properties"]["pk"], json!(1));
    }

    #[test]
    fn a_path_index_out_of_range_is_refused() {
        let path = PackValue::Struct {
            tag: PATH,
            fields: vec![
                PackValue::List(vec![node5(1, "R", 1)]),
                PackValue::List(vec![]),
                PackValue::List(vec![PackValue::Int(1), PackValue::Int(0)]),
            ],
        };
        assert!(to_json(path).unwrap_err().contains("out of range"));
    }

    #[test]
    fn other_structures_keep_their_fields_and_name() {
        let date = PackValue::Struct {
            tag: 0x44,
            fields: vec![PackValue::Int(19000)],
        };
        assert_eq!(
            to_json(date).unwrap(),
            json!({"$type": "Date", "fields": [19000]})
        );
    }

    #[test]
    fn non_finite_floats_are_named() {
        assert_eq!(to_json(PackValue::Float(f64::NAN)).unwrap(), json!("NaN"));
        assert_eq!(
            to_json(PackValue::Float(f64::NEG_INFINITY)).unwrap(),
            json!("-inf")
        );
    }
}
