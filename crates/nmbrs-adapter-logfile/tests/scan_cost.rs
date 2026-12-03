// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The scan's cost (SRD-117 §9.4, axiom LF2).
//!
//! A chunk no rule's literal occurs in must cost a scan and nothing
//! else. This test counts allocations with a counting allocator and
//! asserts there are none while such a chunk is scanned, and that a
//! rule matching every line allocates only that line's field values,
//! since its latest match is published once per chunk.
//!
//! The throughput figures are printed by the ignored test:
//! `cargo test -p nmbrs-adapter-logfile --release --test scan_cost -- --ignored --nocapture`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use nmbrs_adapter_logfile::accum::Accumulator;
use nmbrs_adapter_logfile::rule::{Rule, RuleForm, RuleSpec};
use nmbrs_adapter_logfile::scan::Scanner;
use nmbrs_adapter_logfile::state::TailState;

/// Counts allocations made on the thread that has counting switched on.
struct Counting;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static COUNTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// SAFETY: every method forwards to `System` with its arguments
// unchanged; the counter is an atomic and the flag a thread-local
// `Cell`, neither of which allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.try_with(std::cell::Cell::get).unwrap_or(false) {
            ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The allocations made on this thread while `work` runs.
fn allocations_in(work: impl FnOnce()) -> u64 {
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    COUNTING.with(|c| c.set(true));
    work();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.load(Ordering::Relaxed) - before
}

fn rules() -> Vec<Rule> {
    let spec = |name: &str, form| RuleSpec {
        name: name.into(),
        form,
        record: Vec::new(),
        keep_line: false,
    };
    vec![
        Rule::compile(&spec(
            "started",
            RuleForm::Contains("Startup complete".into()),
        ))
        .unwrap(),
        Rule::compile(&spec(
            "flushed",
            RuleForm::Pattern("Flushed <rows:u64> rows in <ms:f64>ms".into()),
        ))
        .unwrap(),
        Rule::compile(&spec(
            "compacted",
            RuleForm::Regex {
                source: r"Compacted (?P<n>\d+) sstables".into(),
                fields: vec![("n".into(), nmbrs_adapter_logfile::pattern::FieldType::U64)],
            },
        ))
        .unwrap(),
    ]
}

/// A megabyte or so of log in which one line in `every` holds a flush.
/// With `every == 0` no line does.
fn log(every: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut n = 0usize;
    while out.len() < 1 << 20 {
        n += 1;
        if every > 0 && n.is_multiple_of(every) {
            out.extend_from_slice(
                format!("2026-12-03 10:00:00,000 INFO  [flush-{n}] Flushed {n} rows in 1.5ms\n")
                    .as_bytes(),
            );
        } else {
            out.extend_from_slice(
                format!("2026-12-03 10:00:00,000 DEBUG [worker-{n}] handled request {n} for tenant-{}\n", n % 97)
                    .as_bytes(),
            );
        }
    }
    out
}

fn setup() -> (Scanner, Accumulator, Arc<TailState>) {
    let scanner = Scanner::new(rules()).unwrap();
    let state = Arc::new(TailState::new("t", scanner.rules(), &[], 16));
    let mut acc = Accumulator::new(state.clone(), None);
    acc.set_file(state.open_file("app.log"));
    (scanner, acc, state)
}

#[test]
fn a_chunk_no_literal_occurs_in_allocates_nothing() {
    let chunk = log(0);
    let (scanner, mut acc, state) = setup();
    // Once outside the count, so one-time lazy setup inside the
    // searcher is not mistaken for per-chunk work.
    scanner.scan(&chunk, &mut acc);
    let allocations = allocations_in(|| {
        acc.begin();
        scanner.scan(&chunk, &mut acc);
        acc.publish();
    });
    assert_eq!(
        allocations, 0,
        "a megabyte with no match must cost no allocation"
    );
    assert_eq!(state.rules[1].published().count, 0);
}

#[test]
fn a_rule_that_matches_every_line_allocates_only_its_field_values() {
    let chunk = log(1);
    let lines = chunk.iter().filter(|b| **b == b'\n').count() as u64;
    let (scanner, mut acc, state) = setup();
    acc.begin();
    scanner.scan(&chunk, &mut acc);
    acc.publish();
    let allocations = allocations_in(|| {
        acc.begin();
        scanner.scan(&chunk, &mut acc);
        acc.publish();
    });
    assert_eq!(state.rules[1].published().count, 2 * lines);
    assert!(lines > 10_000, "the chunk holds many lines: {lines}");
    // One per match, for the match's field values, and a handful per
    // chunk for what is published. Nothing else per line.
    assert!(
        allocations <= lines + 16,
        "{allocations} allocations for {lines} matching lines: only a match's field values may be allocated per line"
    );
}

/// Prints megabytes per second at three hit rates. Not an assertion:
/// the figure depends on the machine.
#[test]
#[ignore = "prints throughput; run with --release --ignored --nocapture"]
fn throughput() {
    for (label, every) in [
        ("no line matches", 0),
        ("1 line in 1000", 1000),
        ("every line", 1),
    ] {
        let chunk = log(every);
        let (scanner, mut acc, _state) = setup();
        let rounds = 200;
        let started = std::time::Instant::now();
        for _ in 0..rounds {
            acc.begin();
            scanner.scan(&chunk, &mut acc);
            acc.publish();
        }
        let megabytes = (chunk.len() * rounds) as f64 / (1 << 20) as f64;
        println!(
            "{label:>16}: {:8.0} MiB/s",
            megabytes / started.elapsed().as_secs_f64()
        );
    }
}
