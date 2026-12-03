// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The last-seen checkpoint (SRD-117 §3.6): a later tail goes on from
//! where an earlier one stopped, across rotation, and does not trust a
//! position the log no longer agrees with.

mod support;

use nmbrs_adapter_logfile::checkpoint::Store;
use nmbrs_adapter_logfile::fileset::Order;
use nmbrs_adapter_logfile::spec::{CheckpointMissing, Start, TailSpec};
use support::*;

/// A numbered-rotation tail on `home` and a store that keeps its
/// position beside it.
fn setup(home: &std::path::Path) -> (TailSpec, Store) {
    let mut spec = spec(&format!(
        "{}/logs/{}",
        home.display(),
        r"app\.log(\.(\d+))?"
    ));
    spec.order = Order::Descending;
    spec.start = Start::Checkpoint;
    spec.checkpoint_missing = CheckpointMissing::Start(Start::Beginning);
    std::fs::create_dir_all(home.join("logs")).unwrap();
    (spec, Store::new(Some(home.join(".logfile")), None))
}

/// Run a tail until it has seen `count` events, close it, and return
/// the event numbers it saw.
fn session(spec: &TailSpec, store: &Store, count: u64) -> Vec<u64> {
    let tail = start_with(spec.clone(), store.clone(), None);
    if count == 0 {
        wait_following(&tail);
    } else {
        wait_events(&tail, count);
    }
    tail.close();
    event_numbers(&tail)
}

#[test]
fn a_later_tail_reads_only_what_the_earlier_one_did_not() {
    let home = dir("resume");
    let (spec, store) = setup(&home);
    let live = home.join("logs/app.log");
    append(&live, "event 1\nevent 2\n");
    assert_eq!(
        session(&spec, &store, 2),
        vec![1, 2],
        "no record yet: from the beginning"
    );
    append(&live, "event 3\n");
    assert_eq!(session(&spec, &store, 1), vec![3]);
    assert_eq!(
        session(&spec, &store, 0),
        Vec::<u64>::new(),
        "nothing new, nothing read"
    );
}

#[test]
fn the_position_follows_its_file_through_rotation() {
    let home = dir("rotated");
    let (spec, store) = setup(&home);
    let live = home.join("logs/app.log");
    append(&live, "event 1\n");
    assert_eq!(session(&spec, &store, 1), vec![1]);

    // While nothing is reading: more lines, a rotation, more lines.
    append(&live, "event 2\n");
    std::fs::rename(&live, home.join("logs/app.log.1")).unwrap();
    append(&live, "event 3\n");
    assert_eq!(
        session(&spec, &store, 2),
        vec![2, 3],
        "the rest of the renamed file, then the new one"
    );
}

#[test]
fn a_file_rewritten_since_the_position_was_recorded_is_not_trusted() {
    let home = dir("rewritten");
    let (mut spec, store) = setup(&home);
    let live = home.join("logs/app.log");
    append(&live, "event 1\nevent 2\n");
    assert_eq!(session(&spec, &store, 2), vec![1, 2]);

    // Same file, same length, different content before the offset.
    std::fs::write(&live, "event 8\nevent 9\n").unwrap();
    spec.checkpoint_missing = CheckpointMissing::Error;
    let (name, message) = wait_fault(&start_with(spec.clone(), store.clone(), None));
    assert_eq!(name, "logfile_checkpoint_missing");
    assert!(message.contains("rewritten or replaced"), "{message}");

    spec.checkpoint_missing = CheckpointMissing::Start(Start::Beginning);
    assert_eq!(session(&spec, &store, 2), vec![8, 9], "falls back as told");
}

#[test]
fn with_no_record_the_default_is_to_refuse() {
    let home = dir("norecord");
    let (mut spec, store) = setup(&home);
    append(&home.join("logs/app.log"), "event 1\n");
    spec.checkpoint_missing = CheckpointMissing::Error;
    let (name, message) = wait_fault(&start_with(spec, store, None));
    assert_eq!(name, "logfile_checkpoint_missing");
    assert!(message.contains("no position was recorded"), "{message}");
}

#[test]
fn a_file_gone_from_the_set_is_reported_as_gone() {
    let home = dir("gone");
    let (mut spec, store) = setup(&home);
    let live = home.join("logs/app.log");
    append(&live, "event 1\n");
    assert_eq!(session(&spec, &store, 1), vec![1]);
    // Moved out of the set and kept, so its inode is not handed to
    // the file created next.
    std::fs::rename(&live, home.join("logs/archived.txt")).unwrap();
    append(&home.join("logs/app.log.1"), "event 2\n");
    spec.checkpoint_missing = CheckpointMissing::Error;
    let (name, message) = wait_fault(&start_with(spec, store, None));
    assert_eq!(name, "logfile_checkpoint_missing");
    assert!(message.contains("no longer in the set"), "{message}");
}
