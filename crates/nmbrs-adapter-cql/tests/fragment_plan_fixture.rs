// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The fragment plan against the shared predicated fixture (SRD-115
//! §4.3): the forms a program reports are planned into statements
//! before any cycle, and every query and every record then binds by
//! form index with no text composed.
//!
//! The dataset is the one vectordata embeds, reached through polydat.
//! It is regenerated, so these tests assert properties of it and not
//! particular rows.

use std::sync::{Arc, Mutex};

use nmbrs_adapter_cql::common::fragment::Bound;
use nmbrs_adapter_cql::common::fragment_collections::Collection;
use nmbrs_adapter_cql::common::fragment_plan::{Inventory, Placeholder, Plan, Sink, Source};
use nmbrs_runtime::wires::WireSource;
use polydat::Kernel;
use polydat::ast::Value;
use polydat::dataset_value::DatasetValue;
use polydat::dsl::compile::compile_polydat_interpreter;
use polydat::library::vectors::fixtures;

/// A kernel as the wires a dispenser reads, at the cycle last set.
struct Wires(Mutex<Box<dyn Kernel>>);

impl Wires {
    fn at(&self, cycle: u64) {
        self.0.lock().unwrap().set_inputs(&[cycle]);
    }
}

impl WireSource for Wires {
    fn get(&self, name: &str) -> Option<Value> {
        Some(self.0.lock().unwrap().pull(name))
    }
    fn names(&self) -> Box<dyn Iterator<Item = String> + '_> {
        Box::new(self.0.lock().unwrap().output_names().into_iter())
    }
}

/// The fixture written to a fresh directory, and a kernel over the
/// wires a predicated workload declares for `profile`.
fn kernel(profile: &str) -> (tempfile::TempDir, Wires) {
    let tmp = tempfile::tempdir().expect("a temp directory");
    let dataset = fixtures::predicated(tmp.path()).expect("the fixture");
    let source = format!("{}:{profile}", dataset.display());
    let program = compile_polydat_interpreter(&format!(
        "input cycle: u64\n\
         forms := predicate_forms(\"{source}\")\n\
         filter := predicate_at(forms, cycle)\n\
         layout := record_forms(\"{source}\")\n\
         record := record_at(layout, cycle)\n\
         query := cycle\n\
         k := cycle\n"
    ))
    .expect("the predicated wires compile")
    .into_program();
    let kernel = polydat::KernelProgram::create_kernel(program);
    (tmp, Wires(Mutex::new(kernel)))
}

fn inventory(wires: &Wires, name: &str) -> Inventory {
    match wires.get(name) {
        Some(Value::Dataset(value)) => Inventory::of(&value).expect("a forms value"),
        other => panic!("`{name}` is not a forms value: {other:?}"),
    }
}

/// What a statement was bound with, by position.
#[derive(Default)]
struct Recorded {
    wires: Vec<(usize, String)>,
    bound: Vec<(usize, String)>,
}

impl Sink for Recorded {
    fn wire(&mut self, position: usize, name: &str, _: &Value) -> Result<(), String> {
        self.wires.push((position, name.to_string()));
        Ok(())
    }
    fn bound(&mut self, position: usize, value: Bound<'_>) -> Result<(), String> {
        self.bound.push((position, format!("{value:?}")));
        Ok(())
    }
    fn collection(&mut self, position: usize, value: Collection<'_>) -> Result<(), String> {
        self.bound.push((position, format!("{value:?}")));
        Ok(())
    }
}

/// `SELECT key FROM t WHERE {filter} ORDER BY v ANN OF {query} LIMIT {k}`.
fn select(syntax: &dyn Fn(&str) -> Option<String>) -> Result<(String, Vec<Placeholder>), String> {
    let filter = syntax("filter").ok_or("no syntax for `filter`")?;
    Ok((
        format!("SELECT key FROM t WHERE {filter} ORDER BY v ANN OF ? LIMIT ?"),
        vec![
            Placeholder::Fragment("filter".into()),
            Placeholder::Wire("query".into()),
            Placeholder::Wire("k".into()),
        ],
    ))
}

fn queries(wires: &Wires) -> u64 {
    let Inventory::Predicates(forms) = inventory(wires, "forms") else {
        panic!("predicate forms");
    };
    forms.census.count()
}

/// Every form of the mixed set is a statement known before the first
/// cycle, or was refused then with its predicate count; every query
/// then binds exactly the parameters its statement has.
#[test]
fn every_query_binds_the_statement_its_form_selected() {
    let (_tmp, wires) = kernel("default");
    let Inventory::Predicates(forms) = inventory(&wires, "forms") else {
        panic!("predicate forms");
    };
    assert!(
        forms.census.forms().len() > 1,
        "the mixed set has several forms"
    );

    let plan = match Plan::build(vec![("filter".into(), inventory(&wires, "forms"))], select) {
        Ok(plan) => plan,
        Err(refusal) => {
            // The fixture's mixed set may hold a form CQL cannot say.
            // Then construction fails once, naming each such form with
            // the predicates behind it, and no query is issued.
            assert!(refusal.contains("fragment `filter`"), "{refusal}");
            assert!(refusal.contains("forms cannot be prepared"), "{refusal}");
            assert!(refusal.contains("predicates)"), "{refusal}");
            return;
        }
    };

    assert!(!plan.statements().is_empty());
    assert!(plan.statements().len() <= forms.census.forms().len());
    let counted: u64 = plan
        .statements()
        .iter()
        .flat_map(|s| s.forms.iter().map(|(_, count)| *count))
        .sum();
    assert_eq!(
        counted,
        forms.census.count(),
        "every predicate has a statement"
    );

    for (index, statement) in plan.statements().iter().enumerate() {
        let markers = statement.text.matches('?').count();
        let parameters = plan.parameters(index);
        assert_eq!(parameters.len(), markers, "{}", statement.text);
        // The predicate's values come first, then the two wires.
        assert_eq!(
            &parameters[markers - 2..],
            &[Source::Wire("query".into()), Source::Wire("k".into())]
        );
    }

    for query in 0..queries(&wires) {
        wires.at(query);
        let selected = plan.select(&wires).expect("a planned form");
        let statement = &plan.statements()[selected.statement];
        let mut recorded = Recorded::default();
        plan.bind(&selected, &wires, &mut recorded).expect("binds");

        let markers = statement.text.matches('?').count();
        let mut positions: Vec<usize> = recorded
            .bound
            .iter()
            .chain(&recorded.wires)
            .map(|(position, _)| *position)
            .collect();
        positions.sort_unstable();
        assert_eq!(
            positions,
            (0..markers).collect::<Vec<_>>(),
            "query {query}: one value per marker of {}",
            statement.text
        );
        assert_eq!(recorded.wires.len(), 2, "query {query}");
        assert!(
            !recorded.bound.iter().any(|(_, value)| value == "Null"),
            "query {query}: a comparand is a value: {:?}",
            recorded.bound
        );
    }
}

/// A uniform set has one form: one statement, and no selection.
#[test]
fn a_uniform_set_is_one_statement() {
    let (_tmp, wires) = kernel("100-uniform-2-1e-1");
    let plan = Plan::build(vec![("filter".into(), inventory(&wires, "forms"))], select)
        .expect("a two-condition form CQL can say");
    assert_eq!(plan.statements().len(), 1);
    let statement = &plan.statements()[0];
    assert_eq!(
        statement.text.matches(" AND ").count(),
        1,
        "{}",
        statement.text
    );
    assert_eq!(plan.describe().len(), 1);

    for query in 0..queries(&wires) {
        wires.at(query);
        let selected = plan.select(&wires).unwrap();
        assert_eq!(selected.statement, 0);
        let mut recorded = Recorded::default();
        plan.bind(&selected, &wires, &mut recorded).unwrap();
        assert_eq!(
            recorded.bound.len(),
            statement.text.matches('?').count() - 2
        );
    }
}

/// A record is one form, its layout: a tuple of markers written once,
/// and each row's fields bound in layout order.
#[test]
fn a_record_binds_every_field_in_layout_order() {
    let (_tmp, wires) = kernel("default");
    let Inventory::Records(layout) = inventory(&wires, "layout") else {
        panic!("record forms");
    };
    let fields = layout.layout.names().len();
    assert!(fields > 1);

    let plan = Plan::build(
        vec![("record".into(), inventory(&wires, "layout"))],
        |syntax| {
            let record = syntax("record").ok_or("no syntax for `record`")?;
            Ok((
                format!("INSERT INTO t (key, {}) VALUES (?, {record})", "…"),
                vec![
                    Placeholder::Wire("k".into()),
                    Placeholder::Fragment("record".into()),
                ],
            ))
        },
    )
    .expect("every fixture field has a CQL type");

    assert_eq!(plan.statements().len(), 1);
    assert_eq!(plan.statements()[0].text.matches('?').count(), fields + 1);
    assert_eq!(plan.parameters(0).len(), fields + 1);

    for row in [0u64, 57, 189] {
        wires.at(row);
        let selected = plan.select(&wires).unwrap();
        let mut recorded = Recorded::default();
        plan.bind(&selected, &wires, &mut recorded).unwrap();
        assert_eq!(recorded.wires, vec![(0, "k".to_string())], "row {row}");
        let positions: Vec<usize> = recorded.bound.iter().map(|(p, _)| *p).collect();
        assert_eq!(positions, (1..=fields).collect::<Vec<_>>(), "row {row}");
    }
}

/// Two predicates that each vary by form would multiply the
/// statements, and are refused by name.
#[test]
fn two_varying_predicates_in_one_statement_are_refused() {
    let (_tmp, wires) = kernel("default");
    let Inventory::Predicates(forms) = inventory(&wires, "forms") else {
        panic!("predicate forms");
    };
    // Only meaningful when the set's forms can all be prepared.
    if Plan::build(
        vec![("filter".into(), Inventory::Predicates(forms.clone()))],
        select,
    )
    .is_err()
    {
        return;
    }
    let err = Plan::build(
        vec![
            ("filter".into(), Inventory::Predicates(forms.clone())),
            ("other".into(), Inventory::Predicates(forms)),
        ],
        select,
    )
    .unwrap_err();
    assert!(err.contains("filter, other"), "{err}");
    assert!(err.contains("one predicate only"), "{err}");
}

/// A value that is not of the wire's forms is an error naming the
/// wire, not a bind of something else.
#[test]
fn a_wire_that_yields_something_else_is_an_error() {
    let (_tmp, wires) = kernel("100-uniform-2-1e-1");
    // Planned as the predicate, but the wire named is the record's.
    let plan = Plan::build(
        vec![("record".into(), inventory(&wires, "forms"))],
        |syntax| {
            let filter = syntax("record").ok_or("no syntax")?;
            Ok((
                format!("SELECT key FROM t WHERE {filter}"),
                vec![Placeholder::Fragment("record".into())],
            ))
        },
    )
    .unwrap();
    wires.at(0);
    let selected = plan.select(&wires).unwrap();
    let err = plan
        .bind(&selected, &wires, &mut Recorded::default())
        .unwrap_err();
    assert!(err.contains("fragment wire `record`"), "{err}");
    assert!(err.contains("not a value of its forms"), "{err}");
    // The inventory itself is never mistaken for a cycle's value.
    assert!(matches!(
        wires.get("forms"),
        Some(Value::Dataset(DatasetValue::PredicateForms(_)))
    ));
    let _: Arc<_> = plan.predicate_forms().expect("a predicate point").clone();
}

/// The rules every engine applies to an op with fragment bind points
/// (`fragment_op::plan`), over the same fixture.
mod op_rules {
    use super::*;
    use nmbrs_adapter_cql::common::fragment_op::{self, OpShape, RowWires};
    use nmbrs_workload::bindpoints::LvalueSpec;

    const SELECT: &str = "SELECT key FROM t WHERE {filter} ORDER BY v ANN OF {query} LIMIT {k}";
    const INSERT: &str = "INSERT INTO t (key, c) VALUES ({k}, {record})";

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn plan_of(
        wires: &Wires,
        statement: &str,
        bind_names: &[String],
        lvalue_specs: &[Option<LvalueSpec>],
        text_field: Option<&str>,
        batched: bool,
    ) -> Result<Plan, String> {
        let kernel = wires.0.lock().unwrap();
        let fragments = fragment_op::fragment_wires(&**kernel, bind_names);
        fragment_op::plan(
            &OpShape {
                op: "probe",
                text_field,
                batched,
                statement,
                bind_names,
                lvalue_specs,
            },
            &**kernel,
            &fragments,
        )
    }

    /// The fragments among an op's bind points are found by their
    /// declared type, each once.
    #[test]
    fn fragments_are_the_bind_points_typed_fragment() {
        let (_tmp, wires) = kernel("100-uniform-2-1e-1");
        let kernel = wires.0.lock().unwrap();
        assert_eq!(
            fragment_op::fragment_wires(
                &**kernel,
                &names(&["filter", "query", "filter", "record", "forms"])
            ),
            names(&["filter", "record"])
        );
    }

    /// A statement sent as text has no parameters for a fragment to
    /// become, and a fragment's types are its fields', not asserted.
    #[test]
    fn a_text_statement_and_a_typed_fragment_are_refused() {
        let (_tmp, wires) = kernel("100-uniform-2-1e-1");
        let bind_names = names(&["filter", "query", "k"]);
        let none = vec![None, None, None];

        let err = plan_of(&wires, SELECT, &bind_names, &none, Some("raw"), false).unwrap_err();
        assert!(err.contains("op 'probe'"), "{err}");
        assert!(err.contains("a `raw:` statement is sent as text"), "{err}");

        let asserted = vec![Some(LvalueSpec::Wildcard), None, None];
        let err = plan_of(&wires, SELECT, &bind_names, &asserted, None, false).unwrap_err();
        assert!(err.contains("asserts a type on a fragment"), "{err}");

        let plan = plan_of(&wires, SELECT, &bind_names, &none, None, false).expect("plans");
        assert_eq!(plan.statements().len(), 1);
        assert!(!plan.statements()[0].text.contains('{'));
    }

    /// A batch binds one statement: a record fragment batches, and a
    /// predicate with several forms does not.
    #[test]
    fn a_batch_takes_fragments_of_one_statement_only() {
        let (_tmp, wires) = kernel("default");
        let insert = names(&["k", "record"]);
        let plan = plan_of(&wires, INSERT, &insert, &[None, None], None, true)
            .expect("a record fragment batches");
        assert_eq!(plan.statements().len(), 1);

        let select = names(&["filter", "query", "k"]);
        let none = vec![None, None, None];
        // Only meaningful when the set's forms can all be prepared.
        let Ok(unbatched) = plan_of(&wires, SELECT, &select, &none, None, false) else {
            return;
        };
        assert!(unbatched.statements().len() > 1);
        let err = plan_of(&wires, SELECT, &select, &none, None, true).unwrap_err();
        assert!(err.contains("a batch"), "{err}");
        assert!(
            err.contains(&format!("{} statements", unbatched.statements().len())),
            "{err}"
        );
    }

    /// A batch dispenser binds each row from the values it gathered
    /// at that row's position, after the kernel has moved on: a
    /// fragment value carries its own record.
    #[test]
    fn a_gathered_row_binds_its_own_record() {
        let (_tmp, wires) = kernel("default");
        let bind_names = names(&["k", "record"]);
        let plan = plan_of(&wires, INSERT, &bind_names, &[None, None], None, true).expect("plans");

        let gathered: Vec<Vec<Option<Value>>> = [3u64, 57]
            .into_iter()
            .map(|row| {
                wires.at(row);
                bind_names.iter().map(|name| wires.get(name)).collect()
            })
            .collect();
        // The kernel is now elsewhere.
        wires.at(0);

        let mut bound = Vec::new();
        for row in &gathered {
            let row_wires = RowWires::optional(&bind_names, row);
            let selected = plan.select(&row_wires).unwrap();
            let mut recorded = Recorded::default();
            plan.bind(&selected, &row_wires, &mut recorded).unwrap();
            bound.push(recorded.bound);
        }
        let direct = |row: u64| {
            wires.at(row);
            let selected = plan.select(&wires).unwrap();
            let mut recorded = Recorded::default();
            plan.bind(&selected, &wires, &mut recorded).unwrap();
            recorded.bound
        };
        assert_eq!(bound[0], direct(3));
        assert_eq!(bound[1], direct(57));
        assert_ne!(bound[0], bound[1], "two rows of the fixture differ");
    }
}
