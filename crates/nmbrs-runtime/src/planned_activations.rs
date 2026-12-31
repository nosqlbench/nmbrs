// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The phase activations a plan holds, one for each identity.
//!
//! A phase's identity is its name and its coordinate path, and within
//! an execution a phase runs once for each identity (SRD-18b §"Scope
//! coordinates"). What a phase records is kept under that identity, so
//! a second run under it would be recorded over the first.
//!
//! The loader refuses the cases that the workload's text shows: a loop
//! with no counter that runs a phase, and a phase named twice where no
//! iteration tells the two apart. The rest are known only when the
//! iteration sources are evaluated: one source that yields a value
//! twice, or two iterations beside each other that bind a value in
//! common. The plan pass evaluates every source before any phase runs,
//! and claims each activation here as it reaches it. The second claim
//! of one identity is the refusal, and the run does not start.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// The identities claimed in one plan pass.
///
/// A clone shares the claims, so every branch of the walk claims
/// against the same set.
#[derive(Clone, Debug, Default)]
pub struct PlannedActivations {
    claims: Arc<Mutex<Claims>>,
}

#[derive(Debug, Default)]
struct Claims {
    claimed: HashSet<(String, String)>,
    refusal: Option<String>,
}

impl PlannedActivations {
    /// Claim the activation of `phase` under `coordinates`, the phase's
    /// label as [`polydat::kernel::format_scope_coordinate_path`]
    /// writes it for the coordinate path (empty outside any iteration).
    ///
    /// The second claim of one identity is an error. The first such
    /// error of the pass is kept, and [`Self::refusal`] returns it.
    pub fn claim(&self, phase: &str, coordinates: &str) -> Result<(), String> {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if claims
            .claimed
            .insert((phase.to_string(), coordinates.to_string()))
        {
            return Ok(());
        }
        let refusal = if coordinates.is_empty() {
            format!(
                "phase '{phase}' would run twice with nothing to tell the two runs apart. \
                 A phase runs once for each set of values the iterations around it bind, \
                 since what it records is kept under its name and those values. Put one of \
                 the two under an iteration that binds a value. (SRD-18b §\"Scope \
                 coordinates\".)"
            )
        } else {
            format!(
                "phase '{phase}' would run twice under `{coordinates}`. A phase runs once \
                 for each set of values the iterations around it bind, since what it \
                 records is kept under its name and those values, and two iterations bind \
                 these. Give each iteration values of its own. To keep a value that \
                 repeats, bind its position beside it, as in `(i, v) in (1..=3, <source>)`. \
                 (SRD-18b §\"Scope coordinates\".)"
            )
        };
        if claims.refusal.is_none() {
            claims.refusal = Some(refusal.clone());
        }
        Err(refusal)
    }

    /// The first refusal of the pass, when an identity was claimed
    /// twice.
    pub fn refusal(&self) -> Option<String> {
        self.claims
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refusal
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::PlannedActivations;

    #[test]
    fn one_identity_is_claimed_once() {
        let plan = PlannedActivations::default();
        plan.claim("search", "k=10").unwrap();
        plan.claim("search", "k=100").unwrap();
        plan.claim("load", "k=10").unwrap();
        assert_eq!(plan.refusal(), None);

        let refused = plan.claim("search", "k=10").unwrap_err();
        assert!(
            refused.contains("phase 'search' would run twice under `k=10`"),
            "{refused}"
        );
        assert!(refused.contains("(i, v) in"), "{refused}");
        assert_eq!(plan.refusal(), Some(refused));
    }

    #[test]
    fn a_phase_outside_any_iteration_is_claimed_once() {
        let plan = PlannedActivations::default();
        plan.claim("setup", "").unwrap();
        let refused = plan.claim("setup", "").unwrap_err();
        assert!(
            refused.contains("nothing to tell the two runs apart"),
            "{refused}"
        );
    }

    #[test]
    fn the_first_refusal_is_the_one_kept() {
        let plan = PlannedActivations::default();
        plan.claim("a", "n=1").unwrap();
        plan.claim("b", "n=1").unwrap();
        let first = plan.claim("a", "n=1").unwrap_err();
        let second = plan.claim("b", "n=1").unwrap_err();
        assert_ne!(first, second);
        assert_eq!(plan.refusal(), Some(first));
    }

    #[test]
    fn a_clone_claims_against_the_same_set() {
        let plan = PlannedActivations::default();
        let branch = plan.clone();
        plan.claim("search", "k=10").unwrap();
        assert!(branch.claim("search", "k=10").is_err());
        assert!(plan.refusal().is_some());
    }
}
