// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The fragment bind points of a planned op (SRD-115 §4.3): each
//! with everything derived from its inventory once, at construction.
//! A predicate point holds, per form, the form's binder, its `WHERE`
//! conditions and the CQL type of each parameter; a record point
//! holds the column type of each field, single or collection.

use std::sync::Arc;

use polydat::dataset_value::vectordata::binding::{BindType, PredicateBinder};
use polydat::dataset_value::{PredicateForms, RecordForms};

use super::fragment::CqlType;
use super::fragment_collections::ColumnType;
use super::fragment_syntax;

/// One form of a predicate point, ready to bind.
#[derive(Debug)]
pub(super) struct Form {
    /// The form's conditions in bind order.
    pub(super) binder: PredicateBinder,
    /// The CQL type of each parameter, a condition's values adjacent.
    pub(super) columns: Vec<CqlType>,
    /// The conditions as CQL.
    pub(super) clause: String,
    /// What a person calls this form: its published key.
    pub(super) label: String,
    /// How many predicates of the facet have this form.
    pub(super) count: u64,
}

/// A fragment bind point of the op, with everything derived from its
/// inventory.
#[derive(Debug)]
pub(super) enum Point {
    Predicate {
        wire: String,
        forms: Arc<PredicateForms>,
        by_form: Vec<Form>,
    },
    Record {
        wire: String,
        forms: Arc<RecordForms>,
        columns: Vec<ColumnType>,
    },
}

impl Point {
    pub(super) fn wire(&self) -> &str {
        match self {
            Point::Predicate { wire, .. } | Point::Record { wire, .. } => wire,
        }
    }

    pub(super) fn forms(&self) -> usize {
        match self {
            Point::Predicate { by_form, .. } => by_form.len(),
            Point::Record { .. } => 1,
        }
    }

    pub(super) fn syntax(&self, form: usize) -> String {
        match self {
            Point::Predicate { by_form, .. } => by_form[form].clause.clone(),
            Point::Record { columns, .. } => fragment_syntax::tuple(columns.len()),
        }
    }

    /// The column type of each parameter the point binds, in order.
    /// A predicate's parameters are single values.
    pub(super) fn columns(&self, form: usize) -> Vec<ColumnType> {
        match self {
            Point::Predicate { by_form, .. } => by_form[form]
                .columns
                .iter()
                .map(|&column| ColumnType::One(column))
                .collect(),
            Point::Record { columns, .. } => columns.clone(),
        }
    }
}

/// Prepare every form of a predicate facet, or refuse them all at
/// once with the count of predicates behind each.
pub(super) fn predicate_point(wire: String, forms: Arc<PredicateForms>) -> Result<Point, String> {
    let mut by_form = Vec::with_capacity(forms.census.forms().len());
    let mut refused = Vec::new();
    for form in forms.census.forms() {
        let label = form
            .key()
            .map_or_else(|| form.form().to_string(), str::to_string);
        match prepare_form(form.binder(&forms.layout).map_err(|e| e.to_string())) {
            Ok((binder, columns, clause)) => by_form.push(Form {
                binder,
                columns,
                clause,
                label,
                count: form.count(),
            }),
            Err(why) => refused.push(format!(
                "form `{label}` ({} predicates): {why}",
                form.count()
            )),
        }
    }
    if !refused.is_empty() {
        return Err(format!(
            "fragment `{wire}` ({}): {} of {} forms cannot be prepared: {}",
            forms.origin,
            refused.len(),
            forms.census.forms().len(),
            refused.join("; ")
        ));
    }
    if by_form.is_empty() {
        return Err(format!(
            "fragment `{wire}` ({}): the predicate facet has no forms",
            forms.origin
        ));
    }
    Ok(Point::Predicate {
        wire,
        forms,
        by_form,
    })
}

fn prepare_form(
    binder: Result<PredicateBinder, String>,
) -> Result<(PredicateBinder, Vec<CqlType>, String), String> {
    let binder = binder?;
    // The binder's own template: canonical order, which is the order
    // the binder hands values over in.
    let clause = fragment_syntax::clause(&binder.template())?;
    let mut columns = Vec::with_capacity(clause.parameters);
    for condition in binder.conditions() {
        let column = CqlType::of(&condition.bind_type)
            .map_err(|why| format!("`{}`: {why}", condition.field))?;
        if !column.takes_comparands() {
            return Err(format!(
                "`{}` is a {}, which no predicate comparand binds as",
                condition.field,
                column.name()
            ));
        }
        columns.extend(std::iter::repeat_n(column, condition.arity));
    }
    Ok((binder, columns, clause.text))
}

/// The column type of each field a record binder hands over, in bind
/// order, or every field that has none in the one error.
pub fn record_columns(names: &[String], types: &[BindType]) -> Result<Vec<ColumnType>, String> {
    let mut columns = Vec::with_capacity(types.len());
    let mut refused = Vec::new();
    for (name, bind) in names.iter().zip(types) {
        match ColumnType::of(bind) {
            Ok(column) => columns.push(column),
            Err(why) => refused.push(format!("`{name}`: {why}")),
        }
    }
    if refused.is_empty() {
        Ok(columns)
    } else {
        Err(format!(
            "{} of {} fields have no CQL type: {}",
            refused.len(),
            types.len(),
            refused.join("; ")
        ))
    }
}

pub(super) fn record_point(wire: String, forms: Arc<RecordForms>) -> Result<Point, String> {
    let columns = record_columns(forms.binder.parameters(), forms.binder.types())
        .map_err(|why| format!("fragment `{wire}` ({}): {why}", forms.origin))?;
    Ok(Point::Record {
        wire,
        forms,
        columns,
    })
}
