// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! One identity, one activation (SRD-18b §"Scope coordinates").
//!
//! A phase's identity is its name and its coordinate path: the values
//! the iterations above it bind. What a phase records (its outcome
//! row, its checkpoint entry) is kept under that identity, so within
//! an execution a phase runs once per identity. A scenario that would
//! run one phase twice under one coordinate path is refused here, when
//! the workload loads, before anything runs.
//!
//! Two shapes do that:
//!
//! - a `do_while` / `do_until` with no `counter:` whose body runs a
//!   phase. The counter is the loop's coordinate; without one its
//!   passes cannot be told apart.
//! - a phase named twice where no coordinate tells the two apart:
//!   twice in one scenario list, or in a list and in a scenario that
//!   list includes.
//!
//! A scenario list, an included scenario and a `bindings:` node bind no
//! coordinate, so the phases under them are in the frame of whatever
//! iteration is above. A comprehension and a loop with a counter each
//! open a frame of their own.
//!
//! Whether two iterations bind the same values is not known here: their
//! sources are evaluated when the run is planned, and the plan pass
//! refuses those cases then, before any phase runs (the runtime's
//! `planned_activations`).

use std::collections::HashSet;

use crate::model::ScenarioNode;

/// Refuse the scenario `scenario`, whose tree is `nodes`, if it would
/// run one phase twice under one coordinate path. The message names
/// the phase and says what to change.
pub(crate) fn check(scenario: &str, nodes: &[ScenarioNode]) -> Result<(), String> {
    frame(scenario, nodes, &mut HashSet::new())
}

/// Walk `nodes`, all in one coordinate frame, whose phases seen so far
/// are `seen`.
fn frame<'a>(
    scenario: &str,
    nodes: &'a [ScenarioNode],
    seen: &mut HashSet<&'a str>,
) -> Result<(), String> {
    for node in nodes {
        match node {
            ScenarioNode::Phase(name) => {
                if !seen.insert(name.as_str()) {
                    return Err(format!(
                        "scenario '{scenario}': phase '{name}' is named twice with no \
                         coordinate to tell the two apart, so what the second records \
                         would be kept in place of the first. Wrap one in an iteration \
                         (`for_each`), or give it a phase of its own. \
                         (SRD-18b §\"Scope coordinates\".)"
                    ));
                }
            }
            ScenarioNode::DoWhile {
                condition,
                counter,
                children,
            } => a_loop(scenario, "do_while", condition, counter, children)?,
            ScenarioNode::DoUntil {
                condition,
                counter,
                children,
            } => a_loop(scenario, "do_until", condition, counter, children)?,
            // Each iteration binds its own values: a frame of its own.
            ScenarioNode::Comprehension { children, .. } => {
                frame(scenario, children, &mut HashSet::new())?;
            }
            // No coordinate of their own: the frame above goes on.
            ScenarioNode::IncludedScenario { children, .. }
            | ScenarioNode::Bindings { children, .. } => frame(scenario, children, seen)?,
        }
    }
    Ok(())
}

/// A loop: with a counter its passes are a frame of their own; without
/// one it may run no phase.
fn a_loop(
    scenario: &str,
    kind: &str,
    condition: &str,
    counter: &Option<String>,
    children: &[ScenarioNode],
) -> Result<(), String> {
    if counter.is_none()
        && let Some(name) = first_phase(children)
    {
        return Err(format!(
            "scenario '{scenario}': `{kind}: \"{condition}\"` runs phase '{name}' and \
             declares no `counter:`. Each pass of a loop needs a coordinate to tell it \
             from the others, since what a pass records is kept under the phase's name \
             and coordinates. Add `counter: <name>` to the loop. \
             (SRD-18b §\"Scope coordinates\".)"
        ));
    }
    frame(scenario, children, &mut HashSet::new())
}

/// The first phase anywhere under `nodes`, in document order.
fn first_phase(nodes: &[ScenarioNode]) -> Option<&str> {
    nodes.iter().find_map(|node| match node {
        ScenarioNode::Phase(name) => Some(name.as_str()),
        ScenarioNode::Comprehension { children, .. }
        | ScenarioNode::DoWhile { children, .. }
        | ScenarioNode::DoUntil { children, .. }
        | ScenarioNode::IncludedScenario { children, .. }
        | ScenarioNode::Bindings { children, .. } => first_phase(children),
    })
}

#[cfg(test)]
mod tests;
