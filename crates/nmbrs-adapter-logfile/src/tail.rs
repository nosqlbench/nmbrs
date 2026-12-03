// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A tail: one followed log and the thread that reads it (SRD-117 §3).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::change::{ChangeSource, Closer, select};
use crate::checkpoint::{Store, tail_key};
use crate::fileset::FilePattern;
use crate::reader::Reader;
use crate::rule::{Rule, RuleSpec};
use crate::scan::Scanner;
use crate::spec::TailSpec;
use crate::state::TailState;

/// What a tail is started with.
pub struct TailStart {
    pub spec: TailSpec,
    pub rules: Vec<RuleSpec>,
    /// The rules some op awaits.
    pub awaited: Vec<String>,
    pub store: Store,
    /// When the session started, in nanoseconds since the epoch.
    pub session_start: i64,
    /// A change source to use in place of the one `watch:` selects.
    /// Tests pass a scripted one.
    pub source: Option<Box<dyn ChangeSource>>,
}

/// A running tail. Dropping it stops the reader and waits for it.
pub struct Tail {
    pub spec: TailSpec,
    pub state: Arc<TailState>,
    /// The names of the rules that run on every line.
    pub every_line_rules: Vec<String>,
    closing: Arc<AtomicBool>,
    closer: Arc<Mutex<Closer>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Tail {
    /// Compile the tail's pattern and rules and start its reader.
    pub fn start(start: TailStart) -> Result<Arc<Self>, String> {
        let TailStart {
            spec,
            rules,
            awaited,
            store,
            session_start,
            source,
        } = start;
        let pattern = FilePattern::parse(&spec.file, spec.order)
            .map_err(|e| format!("tail '{}': {e}", spec.name))?;
        let compiled = rules
            .iter()
            .map(Rule::compile)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("tail '{}': {e}", spec.name))?;
        let scanner = Scanner::new(compiled).map_err(|e| format!("tail '{}': {e}", spec.name))?;
        let state = Arc::new(TailState::new(
            &spec.name,
            scanner.rules(),
            &awaited,
            spec.backlog,
        ));
        let every_line_rules = scanner
            .every_line_rules()
            .into_iter()
            .map(String::from)
            .collect();

        let (source, source_reason) = match source {
            Some(source) => (source, None),
            None => select(spec.watch, spec.intervals),
        };
        let closing = Arc::new(AtomicBool::new(false));
        let closer = Arc::new(Mutex::new(source.closer()));
        let reader = Reader {
            key: tail_key(&spec.name, &spec.file),
            spec: spec.clone(),
            pattern,
            scanner,
            state: state.clone(),
            store,
            session_start,
            source,
            source_reason,
            closer: closer.clone(),
            closing: closing.clone(),
        };
        let thread = std::thread::Builder::new()
            .name(format!("logfile:{}", spec.name))
            .spawn(move || reader.run())
            .map_err(|e| format!("tail '{}': starting its reader thread: {e}", spec.name))?;
        Ok(Arc::new(Self {
            spec,
            state,
            every_line_rules,
            closing,
            closer,
            thread: Mutex::new(Some(thread)),
        }))
    }

    /// Stop the reader and wait for it. It takes a last look at the
    /// log and records its position before it ends.
    pub fn close(&self) {
        self.closing.store(true, Ordering::Release);
        let closer = self
            .closer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        closer();
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread {
            // The source may have been replaced between the flag and
            // the call above; the reader sees the flag at its next
            // round either way.
            let _ = thread.join();
        }
    }
}

impl Drop for Tail {
    fn drop(&mut self) {
        self.close();
    }
}
