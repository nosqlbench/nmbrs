// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A tail following one file (SRD-117 §3.5, §3.8): where it starts,
//! growth, an unfinished line, truncation, an oversize line, and a log
//! that is not there.

mod support;

use std::sync::atomic::Ordering;
use std::time::Duration;

use nmbrs_adapter_logfile::change::{ScriptedSource, Wake, Watch};
use nmbrs_adapter_logfile::checkpoint::Store;
use nmbrs_adapter_logfile::spec::{OnTruncate, Start, TimestampMode};
use support::*;

#[test]
fn start_end_reads_only_what_is_written_after_the_tail_opens() {
    let path = dir("end").join("app.log");
    append(&path, "event 1\nevent 2\n");
    let tail = start(spec(path.to_str().unwrap()));
    wait_following(&tail);
    append(&path, "noise\nevent 3\nERROR bad\nevent 4\n");
    wait_events(&tail, 2);
    assert_eq!(event_numbers(&tail), vec![3, 4]);
    assert_eq!(
        tail.state.rules[tail.state.rule_index("fault").unwrap()]
            .published()
            .count,
        1
    );
    wait_for("four lines", &tail.state, |s| lines(s) == 4);
}

#[test]
fn start_beginning_reads_what_is_already_there() {
    let path = dir("beginning").join("app.log");
    append(&path, "event 1\nevent 2\n");
    let mut spec = spec(path.to_str().unwrap());
    spec.start = Start::Beginning;
    let tail = start(spec);
    wait_events(&tail, 2);
    append(&path, "event 3\n");
    wait_events(&tail, 3);
    assert_eq!(event_numbers(&tail), vec![1, 2, 3]);
}

#[test]
fn an_unfinished_line_is_held_until_its_newline_arrives() {
    let path = dir("partial").join("app.log");
    append(&path, "");
    let tail = start(spec(path.to_str().unwrap()));
    wait_following(&tail);
    append(&path, "event 1\neve");
    wait_events(&tail, 1);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(events(&tail.state), 1, "half a line is not a line");
    append(&path, "nt 2\n");
    wait_events(&tail, 2);
    assert_eq!(event_numbers(&tail), vec![1, 2]);
    assert_eq!(tail.state.partial_lines.load(Ordering::Relaxed), 0);
}

#[test]
fn a_line_left_unfinished_at_close_is_matched_as_it_stands_and_counted() {
    let path = dir("close").join("app.log");
    append(&path, "");
    let tail = start(spec(path.to_str().unwrap()));
    wait_following(&tail);
    append(&path, "event 1\nevent 2");
    wait_events(&tail, 1);
    tail.close();
    assert_eq!(events(&tail.state), 2);
    assert_eq!(tail.state.partial_lines.load(Ordering::Relaxed), 1);
}

#[test]
fn a_line_written_just_before_close_is_not_lost() {
    let path = dir("lastlook").join("app.log");
    append(&path, "");
    let mut spec = spec(path.to_str().unwrap());
    // A reader that would not look again for a minute on its own.
    spec.intervals.busy = Duration::from_secs(60);
    spec.intervals.idle = Duration::from_secs(60);
    let tail = start(spec);
    wait_following(&tail);
    append(&path, "event 7\n");
    tail.close();
    assert_eq!(event_numbers(&tail), vec![7]);
}

#[test]
fn truncation_is_an_error_unless_the_tail_is_told_to_restart() {
    let path = dir("truncate").join("app.log");
    append(&path, "event 1\nevent 2\n");
    let mut refusing = spec(path.to_str().unwrap());
    refusing.start = Start::Beginning;
    let tail = start(refusing.clone());
    wait_events(&tail, 2);
    std::fs::write(&path, "event 9\n").unwrap();
    let (name, message) = wait_fault(&tail);
    assert_eq!(name, "logfile_truncated");
    assert!(message.contains("shrank from 16 to 8 bytes"), "{message}");
    drop(tail);

    std::fs::write(&path, "event 1\nevent 2\n").unwrap();
    let mut restarting = refusing;
    restarting.on_truncate = OnTruncate::Restart;
    let tail = start(restarting);
    wait_events(&tail, 2);
    std::fs::write(&path, "event 9\n").unwrap();
    wait_events(&tail, 3);
    assert_eq!(event_numbers(&tail), vec![1, 2, 9]);
    assert_eq!(tail.state.truncations.load(Ordering::Relaxed), 1);
}

#[test]
fn a_line_longer_than_max_line_is_cut_matched_as_cut_and_counted() {
    let path = dir("oversize").join("app.log");
    append(&path, "");
    let mut spec = spec(path.to_str().unwrap());
    spec.max_line = 64;
    spec.chunk = 32;
    let tail = start(spec);
    wait_following(&tail);
    // The first event sits within the cut; the second is beyond it.
    let long = format!("event 1 {} event 2\n", "x".repeat(500));
    append(&path, &long);
    append(&path, "event 3\n");
    wait_events(&tail, 2);
    assert_eq!(event_numbers(&tail), vec![1, 3]);
    assert_eq!(tail.state.oversize_lines.load(Ordering::Relaxed), 1);
    wait_for("two lines", &tail.state, |s| lines(s) == 2);
}

#[test]
fn a_log_that_never_appears_is_a_fault_and_one_that_appears_in_time_is_read() {
    let home = dir("missing");
    let path = home.join("app.log");
    let tail = start(spec(path.to_str().unwrap()));
    let (name, message) = wait_fault(&tail);
    assert_eq!(name, "logfile_missing");
    assert!(message.contains("no file matching"), "{message}");
    drop(tail);

    let late = home.join("late.log");
    let mut patient = spec(late.to_str().unwrap());
    patient.appear_timeout = PATIENCE;
    let tail = start(patient);
    std::thread::sleep(Duration::from_millis(60));
    assert!(!tail.state.is_following());
    append(&late, "event 5\n");
    wait_events(&tail, 1);
    assert_eq!(
        event_numbers(&tail),
        vec![5],
        "everything in a file that appears later is new"
    );
}

#[test]
fn a_tail_closed_while_waiting_for_its_log_ends_without_a_fault() {
    let path = dir("closewait").join("app.log");
    let mut patient = spec(path.to_str().unwrap());
    patient.appear_timeout = PATIENCE;
    let tail = start(patient);
    std::thread::sleep(Duration::from_millis(30));
    tail.close();
    assert!(tail.state.fault().is_none());
}

#[test]
fn what_is_read_does_not_depend_on_the_wakes() {
    let run = |label: &str, script: Vec<Wake>| {
        let path = dir(label).join("app.log");
        append(&path, "event 1\n");
        let mut spec = spec(path.to_str().unwrap());
        spec.start = Start::Beginning;
        let source = ScriptedSource::new(script, Duration::from_millis(1));
        let tail = start_with(spec, Store::default(), Some(Box::new(source)));
        wait_events(&tail, 1);
        for n in 2..=40 {
            append(&path, &format!("noise\nevent {n}\n"));
        }
        wait_events(&tail, 40);
        event_numbers(&tail)
    };
    let expected: Vec<u64> = (1..=40).collect();
    assert_eq!(run("never-hints", Vec::new()), expected);
    assert_eq!(run("always-hints", vec![Wake::Hint; 10_000]), expected);
}

#[test]
fn kernel_notification_follows_a_log_and_reports_itself() {
    let path = dir("notify").join("app.log");
    append(&path, "");
    let mut spec = spec(path.to_str().unwrap());
    spec.watch = Watch::Auto;
    // With a guard this long, only a notification can be what woke the reader.
    spec.intervals.guard = Duration::from_secs(120);
    let tail = start(spec);
    wait_following(&tail);
    let expected = if cfg!(target_os = "linux") {
        "inotify"
    } else if cfg!(target_os = "macos") {
        "kqueue"
    } else {
        "poll"
    };
    // A host with no notification capacity left (a per-user limit
    // shared with every other process) makes the tail poll instead.
    // That is the designed answer, so it is accepted here; what must
    // hold either way is that the log is read.
    let kind = tail.state.watch_kind();
    assert!(kind == expected || kind == "poll", "watching by {kind}");
    append(&path, "event 1\n");
    wait_events(&tail, 1);
    append(&path, "event 2\n");
    wait_events(&tail, 2);
    if kind != "poll" {
        // With a guard of two minutes, only notifications can have
        // woken the reader for those two lines.
        assert_eq!(tail.state.missed_notifications.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn a_log_with_no_timestamps_is_followed_and_says_its_order_is_unverified() {
    let path = dir("unstamped").join("app.log");
    append(&path, "event 1\n");
    let mut spec = spec(path.to_str().unwrap());
    spec.start = Start::Beginning;
    let tail = start(spec.clone());
    wait_events(&tail, 1);
    assert!(tail.state.order_unverified.load(Ordering::Acquire));
    assert_eq!(
        tail.state.lag_ns.load(Ordering::Acquire),
        nmbrs_adapter_logfile::state::NO_LAG
    );
    drop(tail);

    spec.timestamp = TimestampMode::Required;
    let (name, message) = wait_fault(&start(spec));
    assert_eq!(name, "logfile_timestamp");
    assert!(message.contains("`timestamp:` requires one"), "{message}");
}
