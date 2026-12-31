// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The display's tree follows the plan as it grows.
//!
//! The display holds a copy of the plan tree made when the plan was
//! laid. The plan gains nodes while it runs: each coordinate an
//! `optimize:` search evaluates has a scope and a phase of its own
//! (SRD-86 A12), and so has each pass of a loop. A lifecycle event
//! names its node by the executor's id, and the node's lineage is what
//! places it in the display's copy: under its real parents, and never
//! shared with another evaluation.

use nmbrs_tui::state::{EntryKind, PhaseStatus, PhaseSummary, RunState, SceneNodeId, SceneTree};

/// The plan of a search over the phase `probe`: its header, and no
/// phase.
fn search_plan() -> (SceneTree, SceneNodeId) {
    let mut plan = SceneTree::new();
    let search = plan.push(plan.root(), EntryKind::Search, "search · sweep", "");
    plan.set_searched_phase(search, "probe".to_string());
    (plan, search)
}

/// Add the evaluation of `coordinate` to the executor's plan and
/// return its phase node.
fn evaluate(plan: &mut SceneTree, search: SceneNodeId, coordinate: &str) -> SceneNodeId {
    let scope = plan.push(search, EntryKind::Scope, coordinate, "");
    plan.push(scope, EntryKind::Phase, "probe", coordinate)
}

/// The display's rows, as `(depth, kind, name, status)`.
fn rows(state: &RunState) -> Vec<(usize, EntryKind, String, PhaseStatus)> {
    state
        .phases
        .iter()
        .map(|row| (row.depth, row.kind, row.name.clone(), row.status.clone()))
        .collect()
}

#[test]
fn each_evaluation_of_a_search_has_its_own_row_under_the_search() {
    let (mut plan, search) = search_plan();
    let mut display = RunState::new("w.yaml", "default", "stdout");
    display.install_tree(plan.clone());

    for coordinate in ["x=3", "x=4", "x=2"] {
        let phase = evaluate(&mut plan, search, coordinate);
        display.adopt_plan_node(phase, &plan.lineage(phase));
        display.set_phase_running(phase, "probe", coordinate, 1);
        display.set_phase_completed(phase, "probe", coordinate, 0.1, PhaseSummary::default());
    }

    let done = PhaseStatus::Completed;
    let pending = PhaseStatus::Pending;
    // The display's rows count depth from the plan's top level.
    assert_eq!(
        rows(&display),
        [
            (
                0,
                EntryKind::Search,
                "search · sweep".to_string(),
                pending.clone()
            ),
            (1, EntryKind::Scope, "x=3".to_string(), pending.clone()),
            (2, EntryKind::Phase, "probe".to_string(), done.clone()),
            (1, EntryKind::Scope, "x=4".to_string(), pending.clone()),
            (2, EntryKind::Phase, "probe".to_string(), done.clone()),
            (1, EntryKind::Scope, "x=2".to_string(), pending),
            (2, EntryKind::Phase, "probe".to_string(), done),
        ]
    );
}

/// The display's ids are its own once it has added a node the plan
/// does not hold. An event still finds its node, by the lineage it was
/// placed with.
#[test]
fn an_event_finds_its_node_where_the_displays_ids_are_not_the_plans() {
    let (mut plan, search) = search_plan();
    let mut display = RunState::new("w.yaml", "default", "stdout");
    display.install_tree(plan.clone());
    // A phase the plan never held, announced with no lineage: the
    // display gives it a row under the root, and its next id.
    display.set_phase_running(0, "unplanned", "", 1);

    let first = evaluate(&mut plan, search, "x=1");
    let second = evaluate(&mut plan, search, "x=2");
    for phase in [first, second] {
        display.adopt_plan_node(phase, &plan.lineage(phase));
    }
    display.set_phase_running(second, "probe", "x=2", 1);
    display.set_phase_completed(second, "probe", "x=2", 0.1, PhaseSummary::default());

    let statuses: Vec<(String, String, PhaseStatus)> = display
        .phases
        .iter()
        .filter(|row| row.kind == EntryKind::Phase)
        .map(|row| (row.name.clone(), row.labels.clone(), row.status.clone()))
        .collect();
    assert_eq!(
        statuses,
        [
            ("probe".to_string(), "x=1".to_string(), PhaseStatus::Pending),
            (
                "probe".to_string(),
                "x=2".to_string(),
                PhaseStatus::Completed
            ),
            ("unplanned".to_string(), String::new(), PhaseStatus::Running),
        ]
    );
}

/// A plan that enumerates no phase has no total to count against: the
/// gutter shows the count of phases reached, and no denominator.
#[test]
fn a_plan_with_no_enumerated_phase_counts_without_a_total() {
    let (mut plan, search) = search_plan();
    let mut display = RunState::new("w.yaml", "default", "stdout");
    display.install_tree(plan.clone());
    assert!(display.margin_body_stamp().contains("[-/-]"));

    let phase = evaluate(&mut plan, search, "x=1");
    display.adopt_plan_node(phase, &plan.lineage(phase));
    display.set_phase_running(phase, "probe", "x=1", 1);
    let stamp = display.margin_body_stamp();
    assert!(stamp.contains("[1/-]"), "{stamp}");
}
