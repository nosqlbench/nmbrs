// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Captures of a component arrive in the order they were taken, its
//! last one last (SRD-42 §"Captures of a component arrive in the order
//! they were taken").
//!
//! A scheduler tick captures every running component, and a component's
//! teardown takes its last capture. Both go to the cadence reporter.
//! Where the tick held its capture and handed it on after its walk, the
//! teardown's capture, taken later, could be handed on first: the
//! reporter closed the component's path on it and then received the
//! older capture, which it published as a window of its own after the
//! last one. The store's last sample of a counter was then lower than
//! the one before it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use nmbrs_metrics::component::{
    Component, ComponentState, InstrumentRef, attach, capture_tree, stop_and_capture,
};
use nmbrs_metrics::instruments::counter::Counter;
use nmbrs_metrics::labels::Labels;
use nmbrs_metrics::snapshot::{MetricSet, MetricValue};

const TICK: Duration = Duration::from_secs(1);

/// A session with one running phase that holds a counter `ops`.
fn session_with_a_phase() -> (Arc<RwLock<Component>>, Arc<RwLock<Component>>, Arc<Counter>) {
    let root = Component::root(Labels::of("session", "s1"), HashMap::new());
    let phase = Arc::new(RwLock::new(Component::new(
        Labels::of("phase", "load"),
        HashMap::new(),
    )));
    attach(&root, &phase);
    let ops = Arc::new(Counter::new(Labels::of("name", "ops")));
    {
        let mut p = phase.write().unwrap();
        p.register_instrument("ops", InstrumentRef::Counter(ops.clone()))
            .unwrap();
        p.set_state(ComponentState::Running);
    }
    (root, phase, ops)
}

fn of_the_phase(labels: &Labels) -> bool {
    labels.get("phase") == Some("load")
}

fn ops_in(capture: &MetricSet) -> u64 {
    let family = capture.family("ops").expect("the capture holds `ops`");
    let metric = family.metrics().next().expect("one series");
    match metric.point().expect("one point").value() {
        MetricValue::Counter(c) => c.cumulative,
        other => panic!("not a counter: {other:?}"),
    }
}

#[test]
fn a_capture_is_handed_on_before_its_component_can_be_stopped() {
    let (root, phase, ops) = session_with_a_phase();
    ops.inc_by(2);

    let mut handed_on = 0;
    capture_tree(&root, TICK, &mut |labels, capture| {
        if !of_the_phase(labels) {
            return;
        }
        handed_on += 1;
        assert_eq!(ops_in(capture), 2);
        assert!(
            phase.try_write().is_err(),
            "the walk still holds the component while its capture is handed on"
        );
    });
    assert_eq!(handed_on, 1);
    assert!(phase.try_write().is_ok(), "the walk has let go of it");
}

#[test]
fn a_teardown_waits_for_a_capture_under_way_to_be_handed_on() {
    let (root, phase, ops) = session_with_a_phase();
    ops.inc_by(2);

    // What reaches the reporter, in the order it reaches it.
    let arrived: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let mut teardown = None;

    capture_tree(&root, TICK, &mut |labels, capture| {
        if !of_the_phase(labels) {
            return;
        }
        // The phase ends while this capture is on its way: a third op,
        // then the teardown, on another thread.
        ops.inc_by(1);
        teardown = Some(std::thread::spawn({
            let phase = phase.clone();
            let arrived = arrived.clone();
            move || {
                let last = stop_and_capture(&phase, TICK);
                arrived.lock().unwrap().push(ops_in(&last));
            }
        }));
        // Time for the teardown to get ahead, were nothing holding it.
        std::thread::sleep(Duration::from_millis(100));
        arrived.lock().unwrap().push(ops_in(capture));
    });
    teardown
        .expect("the phase was captured")
        .join()
        .expect("teardown");

    assert_eq!(
        *arrived.lock().unwrap(),
        vec![2, 3],
        "the tick's capture arrives first and the last capture last"
    );
}

#[test]
fn a_stopped_component_is_passed_by() {
    let (root, phase, ops) = session_with_a_phase();
    ops.inc_by(3);

    let last = stop_and_capture(&phase, TICK);
    assert_eq!(ops_in(&last), 3);
    assert_eq!(phase.read().unwrap().state(), ComponentState::Stopped);

    let mut handed_on = 0;
    let captured = capture_tree(&root, TICK, &mut |labels, _| {
        if of_the_phase(labels) {
            handed_on += 1;
        }
    });
    assert_eq!(handed_on, 0, "no capture follows a component's last");
    assert!(captured.iter().all(|(labels, _)| !of_the_phase(labels)));
}
