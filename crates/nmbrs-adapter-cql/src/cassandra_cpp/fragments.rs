// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Fragment bind points on the cassandra-cpp engine (SRD-115 §4.3).
//!
//! The engine-neutral plan ([`crate::common::fragment_plan`]) says
//! which statements an op with fragment bind points has and where
//! each parameter comes from. This module carries that out on this
//! driver: it prepares every statement once at dispenser
//! construction, holds each record-borne parameter to the type the
//! cluster reports for it, and binds a cycle's values straight from
//! the record to the driver's statement.

use std::sync::Arc;

use cassandra_cpp as cass;
use polydat::ast::Value;

use super::{
    BinderFn, get_const_data_type_class_name, get_const_data_type_sub_value_type,
    get_const_data_type_value_type,
};
use crate::common::fragment::{Bound, CqlType};
use crate::common::fragment_collections::{Collection, ColumnType as Column};
use crate::common::fragment_plan::{Plan, Selected, Sink, Source};

/// The prepared statements of an op with fragment bind points.
pub(super) struct FragmentStatements {
    plan: Plan,
    /// One prepared statement per statement of the plan.
    prepared: Vec<Arc<cass::PreparedStatement>>,
    /// Per statement, per parameter position: the binder for a
    /// position a wire fills, `None` for one a record fills.
    wire_binders: Vec<Vec<Option<BinderFn>>>,
}

impl FragmentStatements {
    /// Prepare every statement of `plan` and hold its parameters to
    /// the cluster's metadata.
    ///
    /// A record-borne parameter whose cluster type is not the type its
    /// field binds as fails here, naming the statement's forms, the
    /// fragment wire, the position and both types.
    pub(super) async fn prepare(
        session: &cass::Session,
        op: &str,
        plan: Plan,
    ) -> Result<Self, String> {
        let mut prepared = Vec::with_capacity(plan.statements().len());
        let mut wire_binders = Vec::with_capacity(plan.statements().len());
        for (index, statement) in plan.statements().iter().enumerate() {
            let handle = session
                .prepare(&statement.text)
                .await
                .map_err(|e| format!("cassandra-cpp prepare '{}': {e}", statement.text))?;
            let mut binders = Vec::new();
            for (position, source) in plan.parameters(index).into_iter().enumerate() {
                let dt = handle.parameter_data_type(position);
                let cluster = get_const_data_type_value_type(&dt);
                match source {
                    Source::Wire(_) => {
                        let class_name = if cluster == cass::ValueType::CUSTOM {
                            get_const_data_type_class_name(&dt)
                        } else {
                            None
                        };
                        binders.push(Some(super::make_binder(cluster, class_name.as_deref())));
                    }
                    Source::Record { wire, column } => {
                        if !accepts(&dt, column) {
                            let forms: Vec<&str> = statement
                                .forms
                                .iter()
                                .map(|(label, _)| label.as_str())
                                .collect();
                            return Err(format!(
                                "op '{op}': fragment `{wire}` binds parameter {position} as {}, \
                                 but the target declares it {cluster:?}{} in: {}",
                                column.name(),
                                if forms.is_empty() {
                                    String::new()
                                } else {
                                    format!(" (form {})", forms.join(", "))
                                },
                                statement.text,
                            ));
                        }
                        binders.push(None);
                    }
                }
            }
            prepared.push(Arc::new(handle));
            wire_binders.push(binders);
        }
        Ok(Self {
            plan,
            prepared,
            wire_binders,
        })
    }

    /// The first statement's handle, for the dispenser field every
    /// prepared op carries.
    pub(super) fn first(&self) -> Arc<cass::PreparedStatement> {
        self.prepared[0].clone()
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
        specs: &[Option<nmbrs_workload::bindpoints::LvalueSpec>],
    ) -> Vec<polydat::binder::BinderSlot> {
        use nmbrs_workload::bindpoints::LvalueSpec;
        let mut slots = Vec::new();
        for (position, source) in self.plan.parameters(0).into_iter().enumerate() {
            let Source::Wire(wire) = source else { continue };
            let dt = self.prepared[0].parameter_data_type(position);
            let cluster = get_const_data_type_value_type(&dt);
            let class_name = if cluster == cass::ValueType::CUSTOM {
                get_const_data_type_class_name(&dt)
            } else {
                None
            };
            let (lvalue, policy) =
                super::binder_meta::cass_to_polydat(cluster, class_name.as_deref());
            let spec = names
                .iter()
                .position(|name| *name == wire)
                .and_then(|i| specs.get(i))
                .and_then(|spec| spec.as_ref());
            let (lvalue_type, allow_fusion) = match spec {
                Some(LvalueSpec::Wildcard) => (lvalue, true),
                Some(LvalueSpec::Explicit(asserted)) => (*asserted, false),
                None => (lvalue, policy.allow_fusion()),
            };
            slots.push(polydat::binder::BinderSlot {
                wire,
                lvalue_type,
                allow_fusion,
            });
        }
        slots
    }

    /// The plan these statements were prepared from.
    pub(super) fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The statement the cycle's predicate selects, bound and ready
    /// for the caller's modifiers and execution, with its text for
    /// diagnostics.
    pub(super) fn select(
        &self,
        wires: &dyn nmbrs_runtime::wires::WireSource,
    ) -> Result<(cass::Statement, Selected, &str), String> {
        let selected = self.plan.select(wires)?;
        let statement = self.prepared[selected.statement].bind();
        let text = self.plan.statements()[selected.statement].text.as_str();
        Ok((statement, selected, text))
    }

    /// Bind the selected statement's parameters.
    pub(super) fn bind(
        &self,
        selected: &Selected,
        wires: &dyn nmbrs_runtime::wires::WireSource,
        statement: &mut cass::Statement,
    ) -> Result<(), String> {
        let mut sink = CassSink {
            statement,
            binders: &self.wire_binders[selected.statement],
        };
        self.plan.bind(selected, wires, &mut sink)
    }
}

/// Whether a parameter the cluster declares as `declared` takes a
/// value bound as `column`. A collection column takes a collection of
/// the same kind whose elements the cluster's element type takes.
pub(super) fn accepts<T>(declared: &T, column: Column) -> bool {
    use cass::ValueType as V;
    let cluster = get_const_data_type_value_type(declared);
    let element = |index: usize, single: CqlType| {
        get_const_data_type_sub_value_type(declared, index)
            .is_some_and(|cluster| accepts_one(cluster, single))
    };
    match column {
        Column::One(single) => accepts_one(cluster, single),
        Column::List(single) => cluster == V::LIST && element(0, single),
        Column::Set(single) => cluster == V::SET && element(0, single),
        Column::Map(key, value) => cluster == V::MAP && element(0, key) && element(1, value),
    }
}

/// Whether a single value the cluster declares as `cluster` takes one
/// bound as `column`.
fn accepts_one(cluster: cass::ValueType, column: CqlType) -> bool {
    use cass::ValueType as V;
    match column {
        CqlType::Text => matches!(cluster, V::TEXT | V::VARCHAR),
        CqlType::Ascii => matches!(cluster, V::ASCII | V::TEXT | V::VARCHAR),
        CqlType::Boolean => cluster == V::BOOLEAN,
        CqlType::Blob => cluster == V::BLOB,
        CqlType::SmallInt => cluster == V::SMALL_INT,
        CqlType::Int => cluster == V::INT,
        CqlType::BigInt => cluster == V::BIGINT,
        CqlType::Float => cluster == V::FLOAT,
        CqlType::Double => cluster == V::DOUBLE,
        CqlType::Decimal => cluster == V::DECIMAL,
        CqlType::Varint => cluster == V::VARINT,
        CqlType::Timestamp => cluster == V::TIMESTAMP,
        CqlType::TimeUuid => cluster == V::TIMEUUID,
        CqlType::Uuid => cluster == V::UUID,
    }
}

/// Append one element to a driver collection. CQL has no null inside
/// a collection.
fn append<C: cass::CassCollection>(collection: &mut C, value: Bound<'_>) -> Result<(), String> {
    let done = match value {
        Bound::Null => return Err("a collection holds a null, which CQL does not store".into()),
        Bound::Bool(v) => collection.append_bool(v).map(drop),
        Bound::SmallInt(v) => collection.append_int16(v).map(drop),
        Bound::Int(v) => collection.append_int32(v).map(drop),
        Bound::BigInt(v) | Bound::Timestamp(v) => collection.append_int64(v).map(drop),
        Bound::Float(v) => collection.append_float(v).map(drop),
        Bound::Double(v) => collection.append_double(v).map(drop),
        Bound::Text(v) => collection.append_string(v).map(drop),
        // The driver takes the bytes by value.
        Bound::Blob(v) | Bound::Varint(v) => collection.append_bytes(v.to_vec()).map(drop),
        Bound::Uuid(v) => {
            let uuid = uuid::Uuid::from_slice(v).map_err(|e| format!("not a uuid: {e}"))?;
            collection.append_uuid(uuid.into()).map(drop)
        }
        Bound::Decimal { scale, unscaled } => {
            collection.append_decimal_parts(unscaled, scale).map(drop)
        }
    };
    done.map_err(|e| e.to_string())
}

/// A cassandra-cpp statement being bound by the plan.
pub(super) struct CassSink<'a> {
    pub(super) statement: &'a mut cass::Statement,
    pub(super) binders: &'a [Option<BinderFn>],
}

impl Sink for CassSink<'_> {
    fn wire(&mut self, position: usize, name: &str, value: &Value) -> Result<(), String> {
        let binder = self.binders[position]
            .as_ref()
            .ok_or_else(|| format!("position {position} ('{name}') has no wire binder"))?;
        binder(self.statement, position, value)
            .map_err(|e| format!("bind position {position} ('{name}'): {e}"))
    }

    fn bound(&mut self, position: usize, value: Bound<'_>) -> Result<(), String> {
        let statement = &mut *self.statement;
        let done = match value {
            Bound::Null => statement.bind_null(position).map(drop),
            Bound::Bool(v) => statement.bind_bool(position, v).map(drop),
            Bound::SmallInt(v) => statement.bind_int16(position, v).map(drop),
            Bound::Int(v) => statement.bind_int32(position, v).map(drop),
            Bound::BigInt(v) | Bound::Timestamp(v) => statement.bind_int64(position, v).map(drop),
            Bound::Float(v) => statement.bind_float(position, v).map(drop),
            Bound::Double(v) => statement.bind_double(position, v).map(drop),
            Bound::Text(v) => statement.bind_string(position, v).map(drop),
            // The driver takes the bytes by value.
            Bound::Blob(v) | Bound::Varint(v) => {
                statement.bind_bytes(position, v.to_vec()).map(drop)
            }
            Bound::Uuid(v) => {
                let uuid = uuid::Uuid::from_slice(v)
                    .map_err(|e| format!("bind position {position}: not a uuid: {e}"))?;
                statement.bind_uuid(position, uuid.into()).map(drop)
            }
            Bound::Decimal { scale, unscaled } => statement
                .bind_decimal_parts(position, unscaled, scale)
                .map(drop),
        };
        done.map_err(|e| format!("bind position {position}: {e}"))
    }

    fn collection(&mut self, position: usize, value: Collection<'_>) -> Result<(), String> {
        use cass::CassCollection as _;
        let refuse = |why: String| format!("bind position {position}: {why}");
        let statement = &mut *self.statement;
        let done = match value {
            Collection::List(items) => {
                let mut list = cass::List::with_capacity(items.len());
                for item in items {
                    append(&mut list, item).map_err(refuse)?;
                }
                statement.bind_list(position, list).map(drop)
            }
            Collection::Set(items) => {
                let mut set = cass::Set::with_capacity(items.len());
                for item in items {
                    append(&mut set, item).map_err(refuse)?;
                }
                statement.bind_set(position, set).map(drop)
            }
            // A map is appended as key, value, key, value.
            Collection::Map(entries) => {
                let mut map = cass::Map::with_capacity(entries.len());
                for (key, value) in entries {
                    append(&mut map, key).map_err(refuse)?;
                    append(&mut map, value).map_err(refuse)?;
                }
                statement.bind_map(position, map).map(drop)
            }
        };
        done.map_err(|e| refuse(e.to_string()))
    }
}
