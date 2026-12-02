// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A prepared op with fragment bind points, planned once (SRD-115
//! §4.3).
//!
//! A `fragment` wire at a bind point of a `prepared:` op stands for
//! part of the statement: a predicate's conditions, or a record's
//! values. Its syntax differs by *form*, and the forms a wire can
//! carry are a closed set known before the first cycle. [`Plan`] is
//! what an engine builds from that set at dispenser construction:
//!
//! - one statement text per form of the op's predicate (two forms
//!   that write the same text share one), each to be prepared once;
//! - for each statement, where every parameter comes from: a wire, or
//!   a value a fragment's record yields;
//! - the CQL type each record-borne parameter binds as, for the
//!   engine to hold the prepared statement's own metadata to.
//!
//! Per cycle the engine asks the plan which statement the cycle's
//! predicate selects ([`Plan::select`]) and has it bind
//! ([`Plan::bind`]) through a [`Sink`] the engine implements over its
//! driver's statement type. No cycle composes text, walks a template
//! or looks a parameter up by name.

use std::sync::Arc;

use nmbrs_runtime::wires::WireSource;
use polydat::ast::Value;
use polydat::dataset_value::vectordata::binding::Binder;
use polydat::dataset_value::{DatasetValue, PredicateForms, RecordForms};

use super::fragment::{self, Bound};
use super::fragment_collections::{self, Collection, ColumnType};
pub use super::fragment_points::record_columns;
use super::fragment_points::{Point, predicate_point, record_point};

/// The forms a fragment wire's values belong to: what the program
/// reports for the wire before any cycle.
#[derive(Debug, Clone)]
pub enum Inventory {
    /// The forms of a predicate facet.
    Predicates(Arc<PredicateForms>),
    /// The one form of a record facet: its layout.
    Records(Arc<RecordForms>),
}

impl Inventory {
    /// The inventory a `forms` value is, or `None` for any other
    /// dataset value.
    pub fn of(value: &DatasetValue) -> Option<Inventory> {
        match value {
            DatasetValue::PredicateForms(forms) => Some(Inventory::Predicates(forms.clone())),
            DatasetValue::RecordForms(forms) => Some(Inventory::Records(forms.clone())),
            DatasetValue::AdmittedRows(_)
            | DatasetValue::Predicate(_)
            | DatasetValue::Record(_) => None,
        }
    }
}

/// A placeholder of the statement text, in the order written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placeholder {
    /// A wire bound as one parameter.
    Wire(String),
    /// A fragment wire, spliced as syntax.
    Fragment(String),
}

/// Where one parameter of a statement comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// The wire of this name.
    Wire(String),
    /// A value the fragment point's record yields, of this column
    /// type.
    Record {
        /// The fragment wire.
        wire: String,
        /// The type the value binds as.
        column: ColumnType,
    },
}

/// One statement to prepare.
#[derive(Debug)]
pub struct Statement {
    /// The statement text, every placeholder resolved.
    pub text: String,
    /// The forms of the op's predicate that select this statement, as
    /// people call them, with their predicate counts.
    pub forms: Vec<(String, u64)>,
    /// What the statement's placeholders are, in order.
    steps: Vec<Step>,
}

#[derive(Debug)]
enum Step {
    Wire(String),
    /// A fragment point, by index, at the form this statement was
    /// composed for.
    Fragment {
        point: usize,
        form: usize,
    },
}

/// The plan of a prepared op with fragment bind points.
#[derive(Debug)]
pub struct Plan {
    points: Vec<Point>,
    statements: Vec<Statement>,
    /// The point whose form selects the statement, when the op has a
    /// predicate with more than one form.
    selector: Option<usize>,
    /// The statement for each form of the selector.
    by_form: Vec<usize>,
}

/// What a cycle selected: the statement, and the selecting fragment's
/// value so binding does not pull it twice.
pub struct Selected {
    /// Index into [`Plan::statements`].
    pub statement: usize,
    value: Option<Value>,
}

/// An engine's statement being bound. The engine implements this over
/// its driver's statement type; positions are the statement's own.
pub trait Sink {
    /// Bind a wire's value at `position`, as the engine binds any wire.
    fn wire(&mut self, position: usize, name: &str, value: &Value) -> Result<(), String>;
    /// Bind a record-borne value at `position`.
    fn bound(&mut self, position: usize, value: Bound<'_>) -> Result<(), String>;
    /// Bind a record-borne collection at `position`.
    fn collection(&mut self, position: usize, value: Collection<'_>) -> Result<(), String>;
}

impl Plan {
    /// Plan an op.
    ///
    /// `fragments` are the op's fragment wires with their inventories.
    /// `compose` writes the statement text once per form: it is given
    /// the syntax for each fragment wire and returns the text with
    /// every other per-cycle placeholder as `?`, and the placeholders
    /// in the order they were written.
    ///
    /// Refused, each naming the op's wire: a form the layout cannot
    /// bind or CQL cannot express, with the number of predicates
    /// behind it and every such form in the one error; a field with no
    /// CQL type; and more than one fragment with more than one form,
    /// which would multiply the statements.
    pub fn build<C>(fragments: Vec<(String, Inventory)>, mut compose: C) -> Result<Plan, String>
    where
        C: FnMut(&dyn Fn(&str) -> Option<String>) -> Result<(String, Vec<Placeholder>), String>,
    {
        let mut points = Vec::with_capacity(fragments.len());
        for (wire, inventory) in fragments {
            points.push(match inventory {
                Inventory::Predicates(forms) => predicate_point(wire, forms)?,
                Inventory::Records(forms) => record_point(wire, forms)?,
            });
        }
        let varying: Vec<usize> = (0..points.len())
            .filter(|&p| points[p].forms() > 1)
            .collect();
        if varying.len() > 1 {
            let names: Vec<&str> = varying.iter().map(|&p| points[p].wire()).collect();
            return Err(format!(
                "more than one fragment here has more than one form ({}); a statement may \
                 vary by one predicate only",
                names.join(", ")
            ));
        }
        let selector = varying.first().copied();
        let forms = selector.map_or(1, |p| points[p].forms());

        let mut statements: Vec<Statement> = Vec::new();
        let mut by_form = Vec::with_capacity(forms);
        for form in 0..forms {
            let form_of = |point: usize| if Some(point) == selector { form } else { 0 };
            let syntax = |name: &str| -> Option<String> {
                let point = points.iter().position(|p| p.wire() == name)?;
                Some(points[point].syntax(form_of(point)))
            };
            let (text, placeholders) = compose(&syntax)?;
            let label = selector.and_then(|p| match &points[p] {
                Point::Predicate { by_form, .. } => {
                    Some((by_form[form].label.clone(), by_form[form].count))
                }
                Point::Record { .. } => None,
            });
            if let Some(existing) = statements.iter().position(|s| s.text == text) {
                statements[existing].forms.extend(label);
                by_form.push(existing);
                continue;
            }
            let mut steps = Vec::with_capacity(placeholders.len());
            for placeholder in placeholders {
                steps.push(match placeholder {
                    Placeholder::Wire(name) => Step::Wire(name),
                    Placeholder::Fragment(name) => {
                        let point = points
                            .iter()
                            .position(|p| p.wire() == name)
                            .ok_or_else(|| format!("no fragment planned for `{name}`"))?;
                        Step::Fragment {
                            point,
                            form: form_of(point),
                        }
                    }
                });
            }
            by_form.push(statements.len());
            statements.push(Statement {
                text,
                forms: label.into_iter().collect(),
                steps,
            });
        }
        Ok(Plan {
            points,
            statements,
            selector,
            by_form,
        })
    }

    /// The statements to prepare, each once.
    pub fn statements(&self) -> &[Statement] {
        &self.statements
    }

    /// Where each parameter of a statement comes from, in position
    /// order: what an engine holds a prepared statement's parameter
    /// metadata to.
    pub fn parameters(&self, statement: usize) -> Vec<Source> {
        let mut out = Vec::new();
        for step in &self.statements[statement].steps {
            match step {
                Step::Wire(name) => out.push(Source::Wire(name.clone())),
                Step::Fragment { point, form } => {
                    let point = &self.points[*point];
                    out.extend(
                        point
                            .columns(*form)
                            .into_iter()
                            .map(|column| Source::Record {
                                wire: point.wire().to_string(),
                                column,
                            }),
                    );
                }
            }
        }
        out
    }

    /// The statement this cycle's predicate selects.
    pub fn select(&self, wires: &dyn WireSource) -> Result<Selected, String> {
        let Some(point) = self.selector else {
            return Ok(Selected {
                statement: 0,
                value: None,
            });
        };
        let wire = self.points[point].wire();
        let value = wires
            .get(wire)
            .ok_or_else(|| format!("no value for fragment wire `{wire}`"))?;
        let Value::Dataset(DatasetValue::Predicate(fragment)) = &value else {
            return Err(not_a_fragment(wire, &value));
        };
        let statement = *self
            .by_form
            .get(fragment.form as usize)
            .ok_or_else(|| foreign_form(wire, fragment.form, self.by_form.len()))?;
        Ok(Selected {
            statement,
            value: Some(value),
        })
    }

    /// Bind the selected statement's parameters, in position order.
    pub fn bind(
        &self,
        selected: &Selected,
        wires: &dyn WireSource,
        sink: &mut dyn Sink,
    ) -> Result<(), String> {
        let mut position = 0usize;
        for step in &self.statements[selected.statement].steps {
            match step {
                Step::Wire(name) => {
                    if let Some(value) = wires.get(name) {
                        sink.wire(position, name, &value)?;
                    }
                    position += 1;
                }
                Step::Fragment { point, form } => {
                    let held;
                    let value = match (&selected.value, self.selector) {
                        (Some(value), Some(selector)) if selector == *point => value,
                        _ => {
                            let wire = self.points[*point].wire();
                            held = wires
                                .get(wire)
                                .ok_or_else(|| format!("no value for fragment wire `{wire}`"))?;
                            &held
                        }
                    };
                    position = self.bind_point(*point, *form, value, position, sink)?;
                }
            }
        }
        Ok(())
    }

    /// Bind one fragment's values from its record, starting at
    /// `position`; returns the position after them.
    fn bind_point(
        &self,
        point: usize,
        form: usize,
        value: &Value,
        position: usize,
        sink: &mut dyn Sink,
    ) -> Result<usize, String> {
        // The driver's first refusal, carried out of the binder's
        // callback, which cannot return one.
        let mut refused: Option<String> = None;
        match (&self.points[point], value) {
            (
                Point::Predicate { wire, by_form, .. },
                Value::Dataset(DatasetValue::Predicate(fragment)),
            ) => {
                let prepared = &by_form[form];
                let record = fragment
                    .forms
                    .predicates
                    .record_bytes(fragment.ordinal)
                    .map_err(|e| format!("`{wire}`: predicate {}: {e}", fragment.ordinal))?;
                let mut at = 0usize;
                prepared
                    .binder
                    .bind_each(&record, |_, comparands| {
                        for comparand in comparands {
                            let column = prepared.columns[at];
                            let bound = fragment::bound_comparand(column, comparand)
                                .and_then(|bound| sink.bound(position + at, bound));
                            if let (Err(why), None) = (bound, &refused) {
                                refused = Some(why);
                            }
                            at += 1;
                        }
                    })
                    .map_err(|e| format!("`{wire}`: predicate {}: {e}", fragment.ordinal))?;
                match refused {
                    Some(why) => Err(format!("`{wire}`: predicate {}: {why}", fragment.ordinal)),
                    None => Ok(position + prepared.columns.len()),
                }
            }
            (
                Point::Record { wire, columns, .. },
                Value::Dataset(DatasetValue::Record(fragment)),
            ) => {
                let record = fragment
                    .forms
                    .records
                    .record_bytes(fragment.ordinal)
                    .map_err(|e| format!("`{wire}`: record {}: {e}", fragment.ordinal))?;
                bind_record(columns, &fragment.forms.binder, &record, position, sink)
                    .map_err(|why| format!("`{wire}`: record {}: {why}", fragment.ordinal))?;
                Ok(position + columns.len())
            }
            (point, other) => Err(not_a_fragment(point.wire(), other)),
        }
    }

    /// The inventory the plan was built from, for the run's log: one
    /// line per statement with the forms that select it.
    pub fn describe(&self) -> Vec<String> {
        self.statements
            .iter()
            .map(|statement| {
                if statement.forms.is_empty() {
                    return statement.text.clone();
                }
                let forms: Vec<String> = statement
                    .forms
                    .iter()
                    .map(|(label, count)| format!("{label} ({count})"))
                    .collect();
                format!("{}: {}", forms.join(", "), statement.text)
            })
            .collect()
    }

    /// The forms the plan's predicate point holds, when it has one.
    pub fn predicate_forms(&self) -> Option<&Arc<PredicateForms>> {
        self.points.iter().find_map(|p| match p {
            Point::Predicate { forms, .. } => Some(forms),
            Point::Record { .. } => None,
        })
    }

    /// The layout the plan's record point holds, when it has one.
    pub fn record_forms(&self) -> Option<&Arc<RecordForms>> {
        self.points.iter().find_map(|p| match p {
            Point::Record { forms, .. } => Some(forms),
            Point::Predicate { .. } => None,
        })
    }
}

/// Bind one record's fields through `binder`, in bind order, starting
/// at `position`. `columns` is the column type of each field the
/// binder hands over.
///
/// A single value binds from the borrowed record view. A collection's
/// elements are read from the record decoded to its node form, which
/// is done once, and only for a layout that has a collection field.
pub fn bind_record(
    columns: &[ColumnType],
    binder: &Binder,
    record: &[u8],
    position: usize,
    sink: &mut dyn Sink,
) -> Result<(), String> {
    let decoded = if columns.iter().any(|column| column.is_collection()) {
        Some(fragment_collections::decode(record)?)
    } else {
        None
    };
    // The first refusal, carried out of the binder's callback, which
    // cannot return one.
    let mut refused: Option<String> = None;
    binder
        .bind_each(record, |slot, field| {
            let at = position + slot;
            let outcome = match columns[slot] {
                ColumnType::One(column) => sink.bound(at, fragment::bound_field(column, &field)),
                column => {
                    // The decoded record holds its fields in the order
                    // the view walks them, which is the field's index.
                    let value = decoded
                        .as_ref()
                        .and_then(|node| node.fields.get_index(field.index))
                        .map(|(_, value)| value);
                    match value.map(|value| fragment_collections::collection(column, value)) {
                        Some(Ok(Some(collection))) => sink.collection(at, collection),
                        Some(Ok(None)) | None => sink.bound(at, Bound::Null),
                        Some(Err(why)) => Err(why),
                    }
                }
            };
            if let (Err(why), None) = (outcome, &refused) {
                refused = Some(why);
            }
        })
        .map_err(|e| e.to_string())?;
    match refused {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

fn not_a_fragment(wire: &str, value: &Value) -> String {
    format!(
        "fragment wire `{wire}` yielded a {}, which is not a value of its forms",
        value.type_name()
    )
}

fn foreign_form(wire: &str, form: u32, forms: usize) -> String {
    format!(
        "fragment wire `{wire}` yielded form {form}, outside the {forms} forms its \
         statement was prepared for"
    )
}
