// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Where a report's items were read from.
//!
//! `nmbrs report` says what it is about to render and from what. A
//! session can answer in two ways (SRD-46): with the report items its
//! run stored when it ended, or, where it stored none (a run still
//! going, a workload that declares no report), with the workload source
//! the run started from. The command names the one it read.

/// The source of a report's items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ItemSource {
    /// The workload file named on the command line.
    WorkloadFile,
    /// The report items the session stored: the `report.<name>` rows
    /// of its newest execution.
    StoredItems,
    /// The workload source the session's newest execution stored. The
    /// session stored no report items.
    StoredWorkload,
    /// Nothing: there is no session store, or it holds neither.
    Nothing,
}

impl ItemSource {
    /// The source, as the command's opening line names it.
    /// `synthesized` says the items were made from the workload's
    /// fixtures, the workload declaring none (SRD-109).
    pub(crate) fn describe(self, synthesized: bool) -> &'static str {
        match (self, synthesized) {
            (ItemSource::WorkloadFile, false) => "workload yaml",
            (ItemSource::WorkloadFile, true) => "workload yaml (synthesized from its fixtures)",
            (ItemSource::StoredItems, _) => "session db (report.* metadata rows)",
            (ItemSource::StoredWorkload, false) => {
                "session db (its stored workload source; the session stored no report items)"
            }
            (ItemSource::StoredWorkload, true) => {
                "session db (synthesized from its stored workload source; the session stored no \
                 report items)"
            }
            (ItemSource::Nothing, _) => "session db (no report items and no workload source)",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ItemSource;

    #[test]
    fn each_source_is_named_for_what_it_is() {
        assert!(ItemSource::StoredItems.describe(false).contains("report.*"));
        for synthesized in [false, true] {
            let stored = ItemSource::StoredWorkload.describe(synthesized);
            assert!(stored.contains("stored workload source"), "{stored}");
            assert!(!stored.contains("report.*"), "{stored}");
        }
        assert!(
            ItemSource::StoredWorkload
                .describe(true)
                .contains("synthesized")
        );
        assert!(
            ItemSource::WorkloadFile
                .describe(true)
                .contains("synthesized")
        );
        assert!(
            ItemSource::Nothing
                .describe(false)
                .contains("no report items")
        );
    }
}
