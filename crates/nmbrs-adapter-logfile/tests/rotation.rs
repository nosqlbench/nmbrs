// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A tail over a rotated set of files (SRD-117 §3.2 to §3.4, §3.8):
//! the reading order, the order check, rotation while reading, and the
//! starting points that depend on the set.

mod support;

use std::sync::atomic::Ordering;

use nmbrs_adapter_logfile::fileset::Order;
use nmbrs_adapter_logfile::spec::Start;
use nmbrs_adapter_logfile::tail::TailStart;
use nmbrs_adapter_logfile::timestamp::{Zone, now_ns};
use support::*;

/// A numbered-rotation pattern over `app.log` in `home`.
fn numbered(home: &std::path::Path) -> nmbrs_adapter_logfile::spec::TailSpec {
    let mut spec = spec(&format!("{}/{}", home.display(), r"app\.log(\.(\d+))?"));
    spec.order = Order::Descending;
    spec.start = Start::Beginning;
    spec.zone = Zone::Utc;
    spec
}

#[test]
fn a_rotated_set_is_read_oldest_first_then_followed() {
    let home = dir("set");
    append(&home.join("app.log.2"), &stamped(1, "event 1"));
    append(&home.join("app.log.1"), &stamped(2, "event 2"));
    append(&home.join("app.log"), &stamped(3, "event 3"));
    let tail = start(numbered(&home));
    wait_events(&tail, 3);
    append(&home.join("app.log"), &stamped(4, "event 4"));
    wait_events(&tail, 4);
    assert_eq!(event_numbers(&tail), vec![1, 2, 3, 4]);
    assert_eq!(tail.state.files.load(Ordering::Acquire), 3);
    assert!(!tail.state.order_unverified.load(Ordering::Acquire));

    let per_file: Vec<(String, u64)> = tail
        .state
        .per_file()
        .iter()
        .map(|f| (f.name.clone(), f.matches[0].load(Ordering::Relaxed)))
        .collect();
    assert_eq!(
        per_file,
        vec![
            ("app.log.2".into(), 1),
            ("app.log.1".into(), 1),
            ("app.log".into(), 2)
        ]
    );
}

#[test]
fn rotation_by_rename_reads_no_line_twice_and_misses_none() {
    let home = dir("rename");
    let live = home.join("app.log");
    append(&live, &stamped(1, "event 1"));
    let tail = start(numbered(&home));
    wait_events(&tail, 1);

    for round in 0u64..5 {
        // A line written to the old file just before it is renamed.
        append(
            &live,
            &stamped(10 + round * 10, &format!("event {}", 10 + round)),
        );
        for n in (1..=round).rev() {
            std::fs::rename(
                home.join(format!("app.log.{n}")),
                home.join(format!("app.log.{}", n + 1)),
            )
            .unwrap();
        }
        std::fs::rename(&live, home.join("app.log.1")).unwrap();
        append(
            &live,
            &stamped(15 + round * 10, &format!("event {}", 20 + round)),
        );
        wait_events(&tail, 3 + round * 2);
    }
    assert_eq!(
        event_numbers(&tail),
        vec![1, 10, 20, 11, 21, 12, 22, 13, 23, 14, 24]
    );
    assert_eq!(tail.state.rotations.load(Ordering::Relaxed), 5);
}

#[test]
fn a_new_stamped_file_is_followed_after_the_one_before_it_is_finished() {
    let home = dir("stamped");
    let mut spec = spec(&format!("{}/{}", home.display(), r"app-(\d+)\.log"));
    spec.start = Start::Beginning;
    spec.zone = Zone::Utc;
    append(&home.join("app-1.log"), &stamped(1, "event 1"));
    let tail = start(spec);
    wait_events(&tail, 1);
    append(&home.join("app-1.log"), &stamped(2, "event 2"));
    append(&home.join("app-2.log"), &stamped(3, "event 3"));
    append(&home.join("app-10.log"), &stamped(4, "event 4"));
    wait_events(&tail, 4);
    append(&home.join("app-10.log"), &stamped(5, "event 5"));
    wait_events(&tail, 5);
    assert_eq!(
        event_numbers(&tail),
        vec![1, 2, 3, 4, 5],
        "10 follows 2: keys are numbers"
    );
}

#[test]
fn files_whose_timestamps_contradict_the_order_are_refused() {
    let home = dir("backwards");
    // Read descending, `.1` should be older than the live file. It is not.
    append(&home.join("app.log.1"), &stamped(50, "event 1"));
    append(&home.join("app.log"), &stamped(10, "event 2"));
    let tail = start(numbered(&home));
    let (name, message) = wait_fault(&tail);
    assert_eq!(name, "logfile_order");
    assert!(
        message.contains("'app.log.1' is read before 'app.log'"),
        "{message}"
    );
    assert!(message.contains("2026-12-03T00:00:50.000Z"), "{message}");
    assert!(message.contains("`order: descending`"), "{message}");
    assert_eq!(
        events(&tail.state),
        0,
        "nothing is read from a set that is out of order"
    );
}

#[test]
fn a_file_that_joins_behind_the_reader_is_refused() {
    let home = dir("behind");
    let mut spec = spec(&format!("{}/{}", home.display(), r"app-(\d+)\.log"));
    spec.start = Start::Beginning;
    append(&home.join("app-5.log"), "event 5\n");
    let tail = start(spec);
    wait_events(&tail, 1);
    append(&home.join("app-3.log"), "event 3\n");
    let (name, message) = wait_fault(&tail);
    assert_eq!(name, "logfile_order");
    assert!(message.contains("'app-3.log' joined the set"), "{message}");
}

#[test]
fn a_file_joining_with_earlier_timestamps_is_refused() {
    let home = dir("joinearly");
    let mut spec = spec(&format!("{}/{}", home.display(), r"app-(\d+)\.log"));
    spec.start = Start::Beginning;
    spec.zone = Zone::Utc;
    append(&home.join("app-1.log"), &stamped(100, "event 1"));
    let tail = start(spec);
    wait_events(&tail, 1);
    append(&home.join("app-2.log"), &stamped(50, "event 2"));
    let (name, message) = wait_fault(&tail);
    assert_eq!(name, "logfile_order");
    assert!(message.contains("'app-2.log' starts earlier"), "{message}");
}

#[test]
fn start_newest_reads_the_live_file_only_and_start_end_only_what_comes_after() {
    let home = dir("newest");
    append(&home.join("app.log.1"), &stamped(1, "event 1"));
    append(&home.join("app.log"), &stamped(2, "event 2"));
    let mut newest = numbered(&home);
    newest.start = Start::Newest;
    let tail = start(newest);
    wait_events(&tail, 1);
    assert_eq!(event_numbers(&tail), vec![2]);
    drop(tail);

    let mut end = numbered(&home);
    end.start = Start::End;
    let tail = start(end);
    wait_following(&tail);
    append(&home.join("app.log"), &stamped(3, "event 3"));
    wait_events(&tail, 1);
    assert_eq!(event_numbers(&tail), vec![3]);
}

#[test]
fn start_session_skips_what_was_stamped_before_the_session_began() {
    let home = dir("session");
    // The session "starts" at 00:30:00 of the day the test lines use.
    let session_start = 1_796_256_000_000_000_000 + 1800 * 1_000_000_000;
    append(
        &home.join("app.log.1"),
        &(stamped(100, "event 1") + &stamped(200, "event 2")),
    );
    append(
        &home.join("app.log"),
        &(stamped(1700, "event 3") + &stamped(1800, "event 4") + &stamped(1900, "event 5")),
    );
    let mut spec = numbered(&home);
    spec.start = Start::Session;
    let tail = nmbrs_adapter_logfile::tail::Tail::start(TailStart {
        spec: spec.clone(),
        rules: rules(),
        awaited: vec!["event".into()],
        store: Default::default(),
        session_start,
        source: None,
    })
    .unwrap();
    wait_events(&tail, 2);
    assert_eq!(event_numbers(&tail), vec![4, 5]);
    drop(tail);

    // A session that starts after every line reads only what follows.
    let tail = nmbrs_adapter_logfile::tail::Tail::start(TailStart {
        spec,
        rules: rules(),
        awaited: vec!["event".into()],
        store: Default::default(),
        session_start: now_ns(),
        source: None,
    })
    .unwrap();
    wait_following(&tail);
    assert_eq!(events(&tail.state), 0);
}

#[test]
fn start_session_without_a_timestamp_format_is_refused() {
    let home = dir("sessionplain");
    append(&home.join("app.log"), "event 1\n");
    let mut spec = numbered(&home);
    spec.start = Start::Session;
    let (name, message) = wait_fault(&start(spec));
    assert_eq!(name, "logfile_timestamp");
    assert!(message.contains("`start: session`"), "{message}");
}

#[test]
fn a_match_carries_its_line_time_and_the_tail_reports_its_lag() {
    let home = dir("times");
    append(&home.join("app.log"), &stamped(3725, "event 1"));
    let tail = start(numbered(&home));
    wait_events(&tail, 1);
    let latest = tail.state.rules[0].published().latest.clone().unwrap();
    assert_eq!(
        latest.at,
        Some(1_796_256_000_000_000_000 + 3725 * 1_000_000_000)
    );
    assert!(
        latest.seen_at > latest.at.unwrap(),
        "read after it was stamped"
    );
    assert_eq!(latest.line.as_deref(), Some("2026-12-03T01:02:05Z event 1"));
    assert!(tail.state.lag_ns.load(Ordering::Acquire) > 0);
}
