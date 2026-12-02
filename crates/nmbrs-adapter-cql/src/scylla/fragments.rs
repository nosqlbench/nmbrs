// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Fragment bind points on the scylla engine (SRD-115 §4.3).
//!
//! The engine-neutral plan ([`crate::common::fragment_plan`]) says
//! which statements an op with fragment bind points has and where
//! each parameter comes from. This module carries that out on this
//! driver: it prepares every statement once at dispenser
//! construction, holds each record-borne parameter to the type the
//! cluster reports for it, and per cycle gathers the selected
//! statement's values into a row the driver serializes.
//!
//! This driver serializes a row after it is assembled, so a value
//! borrowed from a record is copied into a cell here. The
//! cassandra-cpp engine binds the same values in place.

use std::sync::Arc;

use nmbrs_runtime::wires::WireSource;
use nmbrs_workload::bindpoints::LvalueSpec;
use polydat::ast::Value;
use scylla::client::session::Session;
use scylla::cluster::metadata::{CollectionType, ColumnType, NativeType};
use scylla::statement::prepared::PreparedStatement;
use scylla::value::{CqlDecimal, CqlTimestamp, CqlTimeuuid, CqlValue, CqlVarint};

use super::binders::{self, NmbrsCell};
use crate::common::fragment::{Bound, CqlType};
use crate::common::fragment_collections::{Collection, ColumnType as Column};
use crate::common::fragment_plan::{Plan, Sink, Source};

/// The prepared statements of an op with fragment bind points.
pub(super) struct FragmentStatements {
    plan: Plan,
    /// One prepared statement per statement of the plan.
    prepared: Vec<Arc<PreparedStatement>>,
}

/// One value of a gathered row.
pub(super) enum Slot {
    /// A wire's value, converted when the row is serialized.
    Wire(Value),
    /// A record-borne value.
    Cell(CqlValue),
    /// A record-borne null.
    Null,
}

/// A cycle's statement and its values, in parameter order.
pub(super) struct Gathered {
    statement: usize,
    slots: Vec<Slot>,
}

impl FragmentStatements {
    /// Prepare every statement of `plan`, apply `configure` to each
    /// (consistency and the op's modifiers), and hold its parameters
    /// to the cluster's metadata.
    ///
    /// A record-borne parameter whose cluster type is not the type its
    /// field binds as fails here, naming the statement's forms, the
    /// fragment wire, the position and both types.
    pub(super) async fn prepare(
        session: &Session,
        op: &str,
        plan: Plan,
        configure: impl Fn(&mut PreparedStatement),
    ) -> Result<Self, String> {
        let mut prepared = Vec::with_capacity(plan.statements().len());
        for (index, statement) in plan.statements().iter().enumerate() {
            let mut handle = session
                .prepare(statement.text.clone())
                .await
                .map_err(|e| format!("scylla prepare '{}': {e}", statement.text))?;
            configure(&mut handle);
            let specs = handle.get_variable_col_specs();
            let sources = plan.parameters(index);
            if specs.len() != sources.len() {
                return Err(format!(
                    "op '{op}': the target reports {} parameters where {} were written in: {}",
                    specs.len(),
                    sources.len(),
                    statement.text,
                ));
            }
            for (position, (spec, source)) in specs.iter().zip(&sources).enumerate() {
                let Source::Record { wire, column } = source else {
                    continue;
                };
                if !accepts(spec.typ(), *column) {
                    let forms: Vec<&str> = statement
                        .forms
                        .iter()
                        .map(|(label, _)| label.as_str())
                        .collect();
                    return Err(format!(
                        "op '{op}': fragment `{wire}` binds parameter {position} as {}, but \
                         the target declares it {:?}{} in: {}",
                        column.name(),
                        spec.typ(),
                        if forms.is_empty() {
                            String::new()
                        } else {
                            format!(" (form {})", forms.join(", "))
                        },
                        statement.text,
                    ));
                }
            }
            prepared.push(Arc::new(handle));
        }
        Ok(Self { plan, prepared })
    }

    /// The first statement's handle.
    pub(super) fn first(&self) -> Arc<PreparedStatement> {
        self.prepared[0].clone()
    }

    /// The plan these statements were prepared from.
    pub(super) fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The typed slots of the wires this op binds beside its
    /// fragments, for polydat's binder verification: each wire's
    /// position in the first statement, at the type the cluster
    /// reports there, with the workload's own assertion where it wrote
    /// one. `names` and `specs` are the op's per-cycle bind points in
    /// the order written, fragments included.
    pub(super) fn wire_slots(
        &self,
        names: &[String],
        specs: &[Option<LvalueSpec>],
    ) -> Vec<polydat::binder::BinderSlot> {
        let columns = self.prepared[0].get_variable_col_specs();
        let mut slots = Vec::new();
        for (source, column) in self.plan.parameters(0).into_iter().zip(columns.iter()) {
            let Source::Wire(wire) = source else { continue };
            let (lvalue, _) = super::binder_meta::cql_to_polydat(column.typ());
            let spec = names
                .iter()
                .position(|name| *name == wire)
                .and_then(|i| specs.get(i))
                .and_then(|spec| spec.as_ref());
            let (lvalue_type, allow_fusion) = match spec {
                Some(LvalueSpec::Wildcard) => (lvalue, true),
                Some(LvalueSpec::Explicit(asserted)) => (*asserted, false),
                None => (lvalue, matches!(lvalue, polydat::ast::PortType::Str)),
            };
            slots.push(polydat::binder::BinderSlot {
                wire,
                lvalue_type,
                allow_fusion,
            });
        }
        slots
    }

    /// The statement the cycle's predicate selects and the values it
    /// is to be executed with, read from `wires`.
    pub(super) fn gather(&self, wires: &dyn WireSource) -> Result<Gathered, String> {
        let selected = self.plan.select(wires)?;
        let columns = self.prepared[selected.statement].get_variable_col_specs();
        let mut sink = RowSink {
            // A wire with no value binds as empty text, as this
            // engine's prepared path does for any wire.
            slots: (0..columns.len())
                .map(|_| Slot::Wire(Value::Str(String::new().into())))
                .collect(),
            columns: columns.as_slice(),
        };
        self.plan.bind(&selected, wires, &mut sink)?;
        Ok(Gathered {
            statement: selected.statement,
            slots: sink.slots,
        })
    }

    /// The prepared statement a gathered row is for.
    pub(super) fn statement(&self, gathered: &Gathered) -> &Arc<PreparedStatement> {
        &self.prepared[gathered.statement]
    }

    /// The text of the statement a gathered row is for, for errors.
    pub(super) fn text(&self, gathered: &Gathered) -> &str {
        &self.plan.statements()[gathered.statement].text
    }

    /// A gathered row as the driver serializes it.
    pub(super) fn row<'g>(&self, gathered: &'g Gathered) -> Result<Vec<NmbrsCell<'g>>, String> {
        let columns = self.prepared[gathered.statement].get_variable_col_specs();
        cells(&gathered.slots, columns.as_slice())
    }
}

/// Gathered slots as the cells the driver serializes, each at the type
/// the cluster declares for its position.
pub(super) fn cells<'g>(
    slots: &'g [Slot],
    columns: &[scylla::frame::response::result::ColumnSpec<'_>],
) -> Result<Vec<NmbrsCell<'g>>, String> {
    let mut row = Vec::with_capacity(slots.len());
    for (position, (slot, column)) in slots.iter().zip(columns.iter()).enumerate() {
        row.push(match slot {
            Slot::Wire(value) => binders::value_to_cell(column.typ(), value)
                .map_err(|e| format!("position {position}: {e}"))?,
            Slot::Cell(cell) => NmbrsCell::CqlRef(cell),
            Slot::Null => NmbrsCell::Null,
        });
    }
    Ok(row)
}

/// Whether a parameter the cluster declares as `cluster` takes a value
/// bound as `column`. A collection column takes a collection of the
/// same kind whose elements the cluster's element type takes.
pub(super) fn accepts(cluster: &ColumnType<'_>, column: Column) -> bool {
    match (column, cluster) {
        (Column::One(single), cluster) => accepts_one(cluster, single),
        (
            Column::List(element),
            ColumnType::Collection {
                typ: CollectionType::List(inner),
                ..
            },
        )
        | (
            Column::Set(element),
            ColumnType::Collection {
                typ: CollectionType::Set(inner),
                ..
            },
        ) => accepts_one(inner, element),
        (
            Column::Map(key, value),
            ColumnType::Collection {
                typ: CollectionType::Map(inner_key, inner_value),
                ..
            },
        ) => accepts_one(inner_key, key) && accepts_one(inner_value, value),
        (Column::List(_) | Column::Set(_) | Column::Map(_, _), _) => false,
    }
}

/// Whether a single value the cluster declares as `cluster` takes one
/// bound as `column`.
fn accepts_one(cluster: &ColumnType<'_>, column: CqlType) -> bool {
    use NativeType as N;
    let ColumnType::Native(native) = cluster else {
        return false;
    };
    match column {
        CqlType::Text => matches!(native, N::Text),
        CqlType::Ascii => matches!(native, N::Ascii | N::Text),
        CqlType::Boolean => matches!(native, N::Boolean),
        CqlType::Blob => matches!(native, N::Blob),
        CqlType::SmallInt => matches!(native, N::SmallInt),
        CqlType::Int => matches!(native, N::Int),
        CqlType::BigInt => matches!(native, N::BigInt),
        CqlType::Float => matches!(native, N::Float),
        CqlType::Double => matches!(native, N::Double),
        CqlType::Decimal => matches!(native, N::Decimal),
        CqlType::Varint => matches!(native, N::Varint),
        CqlType::Timestamp => matches!(native, N::Timestamp),
        CqlType::TimeUuid => matches!(native, N::Timeuuid),
        CqlType::Uuid => matches!(native, N::Uuid),
    }
}

/// A record-borne value as the driver's own, or `None` for null.
/// `cluster` is the type the cluster declares where the value goes:
/// one sixteen-byte value is a `uuid` or a `timeuuid`, and the column
/// says which.
fn cell(value: Bound<'_>, cluster: &ColumnType<'_>) -> Result<Option<CqlValue>, String> {
    Ok(Some(match value {
        Bound::Null => return Ok(None),
        Bound::Bool(v) => CqlValue::Boolean(v),
        Bound::SmallInt(v) => CqlValue::SmallInt(v),
        Bound::Int(v) => CqlValue::Int(v),
        Bound::BigInt(v) => CqlValue::BigInt(v),
        Bound::Float(v) => CqlValue::Float(v),
        Bound::Double(v) => CqlValue::Double(v),
        Bound::Text(v) => CqlValue::Text(v.to_string()),
        Bound::Blob(v) => CqlValue::Blob(v.to_vec()),
        Bound::Timestamp(v) => CqlValue::Timestamp(CqlTimestamp(v)),
        Bound::Decimal { scale, unscaled } => CqlValue::Decimal(
            CqlDecimal::from_signed_be_bytes_slice_and_exponent(unscaled, scale),
        ),
        Bound::Varint(v) => CqlValue::Varint(CqlVarint::from_signed_bytes_be_slice(v)),
        Bound::Uuid(v) => {
            let uuid = uuid::Uuid::from_slice(v).map_err(|e| format!("not a uuid: {e}"))?;
            match cluster {
                ColumnType::Native(NativeType::Timeuuid) => {
                    CqlValue::Timeuuid(CqlTimeuuid::from(uuid))
                }
                _ => CqlValue::Uuid(uuid),
            }
        }
    }))
}

/// A collection's element as the driver's own. CQL has no null inside
/// a collection.
fn element(value: Bound<'_>, cluster: &ColumnType<'_>) -> Result<CqlValue, String> {
    cell(value, cluster)?
        .ok_or_else(|| "a collection holds a null, which CQL does not store".into())
}

/// A row being gathered by the plan.
pub(super) struct RowSink<'a> {
    pub(super) slots: Vec<Slot>,
    pub(super) columns: &'a [scylla::frame::response::result::ColumnSpec<'a>],
}

impl Sink for RowSink<'_> {
    fn wire(&mut self, position: usize, _name: &str, value: &Value) -> Result<(), String> {
        self.slots[position] = Slot::Wire(value.clone());
        Ok(())
    }

    fn bound(&mut self, position: usize, value: Bound<'_>) -> Result<(), String> {
        self.slots[position] = match cell(value, self.columns[position].typ())
            .map_err(|why| format!("bind position {position}: {why}"))?
        {
            Some(value) => Slot::Cell(value),
            None => Slot::Null,
        };
        Ok(())
    }

    fn collection(&mut self, position: usize, value: Collection<'_>) -> Result<(), String> {
        let refuse = |why: String| format!("bind position {position}: {why}");
        // `accepts` held the cluster's type to the collection's kind
        // when the statement was prepared.
        let ColumnType::Collection { typ, .. } = self.columns[position].typ() else {
            return Err(refuse("the target declares no collection here".into()));
        };
        let gathered = match (value, typ) {
            (Collection::List(items), CollectionType::List(inner)) => CqlValue::List(
                items
                    .into_iter()
                    .map(|item| element(item, inner))
                    .collect::<Result<_, _>>()
                    .map_err(refuse)?,
            ),
            (Collection::Set(items), CollectionType::Set(inner)) => CqlValue::Set(
                items
                    .into_iter()
                    .map(|item| element(item, inner))
                    .collect::<Result<_, _>>()
                    .map_err(refuse)?,
            ),
            (Collection::Map(entries), CollectionType::Map(key, value)) => CqlValue::Map(
                entries
                    .into_iter()
                    .map(|(k, v)| Ok((element(k, key)?, element(v, value)?)))
                    .collect::<Result<_, String>>()
                    .map_err(refuse)?,
            ),
            (_, other) => {
                return Err(refuse(format!(
                    "the target declares {other:?}, which is not this collection"
                )));
            }
        };
        self.slots[position] = Slot::Cell(gathered);
        Ok(())
    }
}
