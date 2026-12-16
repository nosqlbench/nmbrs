// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A phase's cursors as sources (SRD 22, amendment 2026-12-15).
//!
//! Each cursor a phase declares is read through its own data source: a
//! range, or an extending `until_*` kind, narrowed by the partition the
//! cursor is declared `over` (SRD 71). The source is the only authority
//! for the cursor's position; its items' ordinals are written into the
//! cursor's `<cursor>__ordinal` input (`crate::synthesis::FiberBuilder`).
//!
//! A cursor is *targeted* when its ordinal feeds an output of a program
//! an op of the phase is bound against: only targeted cursors advance.
//! The first targeted cursor in declaration order *drives* the phase —
//! its reservation is the phase's cycle sequence — and the others
//! advance one item per dispatched row beside it. A phase whose cursors
//! no op reads is driven by its first declared cursor, whose extent still
//! bounds it.

use std::collections::HashMap;
use std::sync::Arc;

use polydat::iteration::source::{self as src, DataSourceFactory, SourceSchema};
use polydat::kernel::PolydatProgram;

/// The suffix of a cursor's ordinal projection wire.
pub(crate) const ORDINAL: &str = "__ordinal";

/// The name of `cursor`'s ordinal input.
pub(crate) fn ordinal_input(cursor: &str) -> String {
    format!("{cursor}{ORDINAL}")
}

/// Whether `kernel` has a cursor ordinal the fiber writes per row: an
/// input named as a cursor's ordinal projection that no enclosing scope
/// fills through a cell.
///
/// The cursor is the kernel's own (`cursor row = …`) or an enclosing
/// scope's whose `row.ordinal` its body reads; either way the kernel
/// holds the input itself, and a batch advancing to a row writes it
/// (SRD 22, C5). Values the kernel computes from it follow the row.
pub fn has_ordinal_input(kernel: &dyn polydat::Kernel) -> bool {
    kernel
        .input_names()
        .iter()
        .any(|name| name.ends_with(ORDINAL) && kernel.input_is_cell_bound(name) == Some(false))
}

/// What the phase resolved for its cursors at run time, by cursor name:
/// the values each cursor's source is built from.
pub(crate) struct CursorRuntime<'a> {
    /// Each cursor's extent, as resolved once the phase's externs bound.
    pub extents: &'a HashMap<String, u64>,
    /// `until_elapsed` budgets, in milliseconds.
    pub min_ms: &'a HashMap<String, u64>,
    /// `until_passes` budgets.
    pub min_passes: &'a HashMap<String, u64>,
    /// `until_count` budgets.
    pub min_count: &'a HashMap<String, u64>,
    /// Explicit extension deltas.
    pub delta: &'a HashMap<String, u64>,
    /// Partition narrowing `[start, end)` for a cursor declared `over`.
    pub partition: &'a HashMap<String, (u64, u64)>,
    /// The phase's `cycles:`, the extent of a cursor nothing else bounds.
    pub phase_cycles: u64,
}

/// A cursor's name and the factory its readers come from.
#[derive(Clone)]
pub struct CursorFactory {
    /// The cursor's name as declared.
    pub name: String,
    /// The source the cursor reads.
    pub factory: Arc<dyn DataSourceFactory>,
}

/// The sources of a phase's cursors.
pub(crate) struct PhaseCursors {
    /// The cursor whose reservation is the phase's cycle sequence, when
    /// the phase declares any.
    pub driving: Option<CursorFactory>,
    /// The other targeted cursors, in declaration order.
    pub others: Vec<CursorFactory>,
}

/// The sources of the cursors `schemas` declares, targeted by the
/// outputs of `programs` (the programs the phase's ops are bound
/// against).
pub(crate) fn phase_cursors(
    schemas: &[SourceSchema],
    programs: &[Arc<PolydatProgram>],
    runtime: &CursorRuntime<'_>,
) -> PhaseCursors {
    let targeted: Vec<&SourceSchema> = schemas
        .iter()
        .filter(|schema| is_targeted(&schema.name, programs))
        .collect();
    let mut chosen = targeted.into_iter();
    let driving = chosen
        .next()
        .or_else(|| schemas.first())
        .map(|schema| cursor_factory(schema, runtime));
    let others = chosen
        .map(|schema| cursor_factory(schema, runtime))
        .collect();
    PhaseCursors { driving, others }
}

/// Whether an output listed by any of `programs` depends on `cursor`'s
/// ordinal input. A program lists each of its inputs among its outputs
/// as well; those pass the input through and compute nothing from it, so
/// they do not target a cursor.
fn is_targeted(cursor: &str, programs: &[Arc<PolydatProgram>]) -> bool {
    let input = ordinal_input(cursor);
    programs.iter().any(|program| {
        let Some(idx) = program.find_input(&input) else {
            return false;
        };
        program
            .listed_output_names()
            .iter()
            .filter(|output| program.find_input(output).is_none())
            .any(|output| {
                program
                    .resolve_output(output)
                    .and_then(|(node, _)| program.input_provenance_for(node))
                    .is_some_and(|prov| prov.contains(idx))
            })
    })
}

/// The source `schema`'s cursor reads, from what the phase resolved.
fn cursor_factory(schema: &SourceSchema, runtime: &CursorRuntime<'_>) -> CursorFactory {
    // The extent the phase resolved — from the schema's range when the
    // build knew it, else from the bounds pulled once the externs bound
    // (`vector_count("{dataset}:{profile}")`) — or the phase's `cycles:`
    // for a cursor whose bounds nothing gives.
    let extent = runtime
        .extents
        .get(&schema.name)
        .copied()
        .or_else(|| schema.extent())
        .unwrap_or(runtime.phase_cycles);
    // SRD 71: narrow `[0, extent)` to `[start_ord, end_ord)` when the
    // cursor was declared with `over`. Falls back to the full range when
    // no narrowing applies.
    let partitioned = runtime.partition.contains_key(&schema.name);
    let (range_start, range_end) = runtime
        .partition
        .get(&schema.name)
        .copied()
        .unwrap_or((0, extent));
    let effective_extent = range_end.saturating_sub(range_start);
    // For the extending kinds, the declared `base` (the per-pass chunk
    // size, carried in `extent`) keeps its meaning under partition
    // narrowing: the source walks base-sized chunks within
    // `[start_ord, end_ord)` and the partition end is a hard cap
    // (`bounded`), per SRD 71 §"Interaction with existing cursor
    // surface". A base larger than the partition clamps to it.
    let chunk = extent.min(effective_extent);
    // Effective extension delta — the workload's explicit `delta` arg,
    // else the (possibly clamped) base chunk.
    let delta = runtime.delta.get(&schema.name).copied().unwrap_or(chunk);
    let budget = |map: &HashMap<String, u64>| map.get(&schema.name).copied().unwrap_or(0);
    let extending = |policy: Arc<dyn src::ExtensionPolicy>| {
        let f = src::ExtendingRangeSourceFactory::new(&schema.name, range_start, chunk, policy);
        let f = if partitioned { f.bounded(range_end) } else { f };
        Arc::new(f) as Arc<dyn DataSourceFactory>
    };
    let elapsed = || -> Arc<dyn src::ExtensionPolicy> {
        Arc::new(src::UntilElapsedPolicy {
            min_ms: budget(runtime.min_ms),
            delta,
        })
    };
    let passes = || -> Arc<dyn src::ExtensionPolicy> {
        Arc::new(src::UntilPassesPolicy {
            min_passes: budget(runtime.min_passes),
            delta,
        })
    };
    let factory = match &schema.cursor_kind {
        src::CursorKind::Range => Arc::new(src::RangeSourceFactory::named(
            &schema.name,
            range_start,
            range_end,
        )) as Arc<dyn DataSourceFactory>,
        src::CursorKind::ExtendingTimed { .. } => extending(elapsed()),
        src::CursorKind::ExtendingPasses { .. } => extending(passes()),
        src::CursorKind::ExtendingCount { .. } => extending(Arc::new(src::UntilCountPolicy {
            min_count: budget(runtime.min_count),
            delta,
        })),
        src::CursorKind::ExtendingElapsedAndPasses { .. } => extending(Arc::new(src::AndPolicy {
            policies: vec![elapsed(), passes()],
        })),
        src::CursorKind::ExtendingElapsedOrPasses { .. } => extending(Arc::new(src::OrPolicy {
            policies: vec![elapsed(), passes()],
        })),
    };
    CursorFactory {
        name: schema.name.clone(),
        factory,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program(source: &str) -> Arc<PolydatProgram> {
        crate::interpreter_kernel(source)
            .expect("compile")
            .program()
            .clone()
    }

    fn runtime_with<'a>(
        empty: &'a HashMap<String, u64>,
        part: &'a HashMap<String, (u64, u64)>,
    ) -> CursorRuntime<'a> {
        CursorRuntime {
            extents: empty,
            min_ms: empty,
            min_passes: empty,
            min_count: empty,
            delta: empty,
            partition: part,
            phase_cycles: 10,
        }
    }

    #[test]
    fn the_first_cursor_an_output_reads_drives_and_the_rest_follow() {
        let p = program(
            "input cycle: u64\ncursor a = range(0, 5)\ncursor b = range(0, 7)\n\
             cursor c = range(0, 9)\ny := b.ordinal + c.ordinal\n",
        );
        let (empty, part) = (HashMap::new(), HashMap::new());
        let cursors = phase_cursors(
            p.cursor_schemas(),
            std::slice::from_ref(&p),
            &runtime_with(&empty, &part),
        );
        assert_eq!(cursors.driving.map(|c| c.name), Some("b".to_string()));
        assert_eq!(
            cursors
                .others
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["c"]
        );
    }

    #[test]
    fn a_phase_whose_cursors_no_output_reads_is_driven_by_its_first() {
        let p = program("input cycle: u64\ncursor a = range(0, 5)\ny := cycle\n");
        let (empty, part) = (HashMap::new(), HashMap::new());
        let cursors = phase_cursors(
            p.cursor_schemas(),
            std::slice::from_ref(&p),
            &runtime_with(&empty, &part),
        );
        assert_eq!(cursors.driving.map(|c| c.name), Some("a".to_string()));
        assert!(cursors.others.is_empty());
    }

    #[test]
    fn a_partitioned_cursor_reads_its_narrowed_range() {
        let p = program("input cycle: u64\ncursor q = range(0, 1000)\ny := q.ordinal\n");
        let empty = HashMap::new();
        let part = HashMap::from([("q".to_string(), (100, 200))]);
        let cursors = phase_cursors(
            p.cursor_schemas(),
            std::slice::from_ref(&p),
            &runtime_with(&empty, &part),
        );
        let mut reader = cursors.driving.expect("driving").factory.create_reader();
        assert_eq!(reader.next().map(|i| i.ordinal), Some(100));
        assert_eq!(reader.next_chunk(1000).last().map(|i| i.ordinal), Some(199));
        assert!(reader.next().is_none());
    }
}
