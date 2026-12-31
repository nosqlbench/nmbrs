// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The labels a report item takes from the workload's structure
//! (SRD-113 §"Anchor views in explicit reports").
//!
//! A scenario node's `anchor: <view>` names a view, and a view has the
//! coordinate labels of that node. A report refers to one as `@<view>`
//! in three places: a table's `group_by`, a plot's `series`, and
//! `split_by`. This module holds what is written there, at each level
//! of the cascade, and turns it into labels once the views are known.
//!
//! Unlike a style, these add up through the cascade: the labels of the
//! workload's `defaults` come first, then the group's, then the item's
//! own.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::Kind;

/// The views a workload declares: each view's name and its labels, in
/// clause order.
pub type ViewSet = BTreeMap<String, Vec<String>>;

/// The session metadata key the workload's views are stored under.
pub const STORED_KEY: &str = "report_views";

/// The directives that take a view.
pub const KEYS: [&str; 3] = ["group_by", "series", "split_by"];

/// What one level of the cascade says about views. Every entry is as
/// written: a view is `@name`, and anything else is a label.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Views {
    /// The views a table is keyed by, ahead of its own `group_by`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<String>,
    /// The views a plot's series are keyed by, ahead of its own
    /// `series`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<String>,
    /// The views and labels an item is rendered once per tuple of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub split_by: Vec<String>,
}

/// The entries of a comma-separated list, trimmed and unquoted.
fn entries(list: &str) -> Vec<String> {
    list.split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Add `more` to `list`, keeping an entry where it first appears.
fn extend_once(list: &mut Vec<String>, more: impl IntoIterator<Item = String>) {
    for entry in more {
        if !list.contains(&entry) {
            list.push(entry);
        }
    }
}

impl Views {
    /// True when no level said anything.
    pub fn is_empty(&self) -> bool {
        self.group_by.is_empty() && self.series.is_empty() && self.split_by.is_empty()
    }

    /// Add an inner level of the cascade after this one.
    pub fn add(&mut self, inner: &Views) {
        extend_once(&mut self.group_by, inner.group_by.iter().cloned());
        extend_once(&mut self.series, inner.series.iter().cloned());
        extend_once(&mut self.split_by, inner.split_by.iter().cloned());
    }

    /// Take one directive of a `defaults`: `key` is one of [`KEYS`]
    /// and `value` its list.
    ///
    /// `group_by` and `series` take views only there. An item's
    /// queries group by the labels the item names; a label added from
    /// outside would be one they do not carry.
    pub fn take_default(&mut self, key: &str, value: &str) -> Result<(), String> {
        let given = entries(value);
        if given.is_empty() {
            return Err(format!("`{key}` in `defaults` names nothing"));
        }
        let target = match key {
            "split_by" => &mut self.split_by,
            "group_by" | "series" => {
                if let Some(label) = given.iter().find(|e| !e.starts_with('@')) {
                    return Err(format!(
                        "`{key}` in `defaults` takes views (`@<view>`), and `{label}` is a label. \
                         An item's queries group by the labels the item itself names; write \
                         `{label}` on the item"
                    ));
                }
                if key == "group_by" {
                    &mut self.group_by
                } else {
                    &mut self.series
                }
            }
            other => return Err(format!("`{other}` takes no view")),
        };
        extend_once(target, given);
        Ok(())
    }

    /// Take what one line of a table or a plot says about views.
    ///
    /// `None` is a line that says nothing about them. `Some(rest)` is
    /// a line that did: `rest` is what stays in the item's body, the
    /// line with its views taken out, and `None` when nothing is left
    /// of it.
    pub fn take_item_line(
        &mut self,
        kind: Kind,
        line: &str,
    ) -> Result<Option<Option<String>>, String> {
        let line = line.trim();
        if let Some(list) = line.strip_prefix("split_by:") {
            let given = entries(list);
            if given.is_empty() {
                return Err("`split_by:` names nothing".to_string());
            }
            extend_once(&mut self.split_by, given);
            return Ok(Some(None));
        }
        let (word, target) = match kind {
            Kind::Table => ("group_by:", &mut self.group_by),
            Kind::Plot => ("series:", &mut self.series),
            // A stat is one number (SRD-116 §4): there is nothing of
            // it to key by a label.
            Kind::Stat if line.starts_with("group_by:") => {
                return Err(format!(
                    "`{line}`: a stat is one number and has no rows to group. `split_by:`                      renders the row of stats once for each tuple of a view, and a `table` has                      a row for each"
                ));
            }
            _ => return Ok(None),
        };
        if let Some(list) = line.strip_prefix(word) {
            let (views, labels): (Vec<String>, Vec<String>) =
                entries(list).into_iter().partition(|e| e.starts_with('@'));
            if views.is_empty() {
                return Ok(None);
            }
            extend_once(target, views);
            return Ok(Some(
                (!labels.is_empty()).then(|| format!("{word} {}", labels.join(", "))),
            ));
        }
        // A view anywhere else that names labels.
        if kind == Kind::Table
            && let Some(list) = line.strip_prefix("pivot:")
            && let Some(view) = entries(list).into_iter().find(|e| e.starts_with('@'))
        {
            return Err(format!(
                "`pivot:` names the view `{view}`. A view is named in a table's `group_by:`, a \
                 plot's `series:`, or `split_by:`"
            ));
        }
        Ok(None)
    }

    /// What of a cascade reaches an item of `kind`: a table takes
    /// `group_by` and `split_by`, a plot `series` and `split_by`, a
    /// stat `split_by`, and nothing else takes any.
    pub fn for_kind(&self, kind: Kind) -> Views {
        match kind {
            Kind::Table => Views {
                group_by: self.group_by.clone(),
                series: Vec::new(),
                split_by: self.split_by.clone(),
            },
            Kind::Plot => Views {
                group_by: Vec::new(),
                series: self.series.clone(),
                split_by: self.split_by.clone(),
            },
            // A row of stats is split and never keyed.
            Kind::Stat => Views {
                group_by: Vec::new(),
                series: Vec::new(),
                split_by: self.split_by.clone(),
            },
            Kind::Text | Kind::File | Kind::Details => Views::default(),
        }
    }

    /// The lines an item's views are stored as, which are the lines
    /// an item writes them as.
    pub fn item_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (word, list) in [
            ("group_by:", &self.group_by),
            ("series:", &self.series),
            ("split_by:", &self.split_by),
        ] {
            if !list.is_empty() {
                out.push(format!("{word} {}", list.join(", ")));
            }
        }
        out
    }

    /// The names of the views these refer to, each once.
    pub fn referenced(&self) -> Vec<&str> {
        let mut names: Vec<&str> = Vec::new();
        for entry in self
            .group_by
            .iter()
            .chain(&self.series)
            .chain(&self.split_by)
        {
            if let Some(name) = entry.strip_prefix('@')
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        names
    }
}

/// The labels an item takes from its views, once the views are known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemLabels {
    /// The labels the item is keyed by ahead of its own: a table's
    /// rows, a plot's series. They are added to the `by (…)` list of
    /// every aggregation of the item's queries.
    pub keys: Vec<String>,
    /// The labels the item is rendered once per tuple of.
    pub split_by: Vec<String>,
}

impl Views {
    /// The labels these stand for, for an item of `kind`. `self` is
    /// what the item takes: the cascade's, for its kind.
    ///
    /// A label the item is split by is one value throughout a
    /// rendering and keys nothing, so it is left out of the keys: a
    /// workload-wide `group_by: @sweep` under a group's
    /// `split_by: @sweep` gives tables split by the sweep, with no
    /// column that repeats its value.
    pub fn labels(&self, kind: Kind, views: &ViewSet) -> Result<ItemLabels, String> {
        let split_by = labels_of(&self.split_by, views)?;
        let mut keys = match kind {
            Kind::Table => labels_of(&self.group_by, views)?,
            Kind::Plot => labels_of(&self.series, views)?,
            Kind::Stat | Kind::Text | Kind::File | Kind::Details => Vec::new(),
        };
        keys.retain(|key| !split_by.contains(key));
        Ok(ItemLabels { keys, split_by })
    }
}

/// The labels `entries` stand for: each view's labels in place of its
/// name, each label once, where it first appears.
pub fn labels_of(entries: &[String], views: &ViewSet) -> Result<Vec<String>, String> {
    let mut labels: Vec<String> = Vec::new();
    for entry in entries {
        match entry.strip_prefix('@') {
            Some(name) => {
                let of_view = views.get(name).ok_or_else(|| unknown_view(name, views))?;
                extend_once(&mut labels, of_view.iter().cloned());
            }
            None => extend_once(&mut labels, [entry.clone()]),
        }
    }
    Ok(labels)
}

/// The error for a view no scenario node declares.
pub fn unknown_view(name: &str, views: &ViewSet) -> String {
    if views.is_empty() {
        format!(
            "`@{name}` names a view, and no scenario node of this workload declares one. A view \
             is declared with `anchor: {name}` on a `for` node of a scenario"
        )
    } else {
        format!(
            "`@{name}` names a view no scenario node declares. The views are: {}",
            views
                .iter()
                .map(|(view, labels)| format!("`{view}` ({})", labels.join(", ")))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// The views as the session stores them.
pub fn to_stored(views: &ViewSet) -> String {
    serde_json::to_string(views).expect("a map of string lists is JSON")
}

/// The views a session stored.
pub fn from_stored(text: &str) -> Result<ViewSet, String> {
    serde_json::from_str(text).map_err(|e| format!("the session's stored views: {e}"))
}

#[cfg(test)]
mod report_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn views() -> ViewSet {
        ViewSet::from([
            (
                "cell".to_string(),
                vec!["ds".to_string(), "tier".to_string()],
            ),
            ("pass".to_string(), vec!["round".to_string()]),
        ])
    }

    #[test]
    fn a_view_stands_for_its_labels_in_clause_order() {
        let entries = vec!["@cell".to_string(), "conc".to_string(), "tier".to_string()];
        assert_eq!(
            labels_of(&entries, &views()).unwrap(),
            ["ds", "tier", "conc"]
        );
    }

    #[test]
    fn an_unknown_view_lists_the_views_there_are() {
        let err = labels_of(&["@cel".to_string()], &views()).unwrap_err();
        assert!(err.contains("`@cel`"), "{err}");
        assert!(err.contains("`cell` (ds, tier)"), "{err}");
        assert!(err.contains("`pass` (round)"), "{err}");
        let none = labels_of(&["@cell".to_string()], &ViewSet::new()).unwrap_err();
        assert!(none.contains("anchor: cell"), "{none}");
    }

    #[test]
    fn the_cascade_adds_up_and_keeps_an_entry_where_it_first_appears() {
        let mut outer = Views::default();
        outer.take_default("group_by", "@cell").unwrap();
        outer.take_default("split_by", "@pass, profile").unwrap();
        let mut inner = Views::default();
        inner.take_default("group_by", "@pass, @cell").unwrap();
        outer.add(&inner);
        assert_eq!(outer.group_by, ["@cell", "@pass"]);
        assert_eq!(outer.split_by, ["@pass", "profile"]);
    }

    #[test]
    fn a_defaults_group_by_takes_views_only() {
        let err = Views::default()
            .take_default("group_by", "@cell, conc")
            .unwrap_err();
        assert!(err.contains("`conc` is a label"), "{err}");
        let err = Views::default().take_default("series", "k").unwrap_err();
        assert!(err.contains("`k` is a label"), "{err}");
        assert!(Views::default().take_default("split_by", "profile").is_ok());
    }

    #[test]
    fn an_items_line_gives_up_its_views_and_keeps_its_labels() {
        let mut v = Views::default();
        let kept = v
            .take_item_line(Kind::Table, "group_by: @cell, conc")
            .unwrap();
        assert_eq!(kept, Some(Some("group_by: conc".to_string())));
        assert_eq!(v.group_by, ["@cell"]);

        // A line of views alone leaves nothing in the body.
        let mut v = Views::default();
        assert_eq!(
            v.take_item_line(Kind::Plot, "series: @cell").unwrap(),
            Some(None)
        );
        assert_eq!(v.series, ["@cell"]);

        // A line with no view is the body's own.
        let mut v = Views::default();
        assert_eq!(
            v.take_item_line(Kind::Table, "group_by: conc").unwrap(),
            None
        );
        assert_eq!(v.take_item_line(Kind::Plot, "series: k").unwrap(), None);
        assert!(v.is_empty());

        // `split_by` is taken whole.
        assert_eq!(
            v.take_item_line(Kind::Plot, "split_by: @cell, profile")
                .unwrap(),
            Some(None)
        );
        assert_eq!(v.split_by, ["@cell", "profile"]);
    }

    #[test]
    fn an_item_takes_the_labels_of_its_kind_and_a_split_label_keys_nothing() {
        let views: ViewSet = [
            (
                "cell".to_string(),
                vec!["ds".to_string(), "tier".to_string()],
            ),
            ("pass".to_string(), vec!["round".to_string()]),
        ]
        .into_iter()
        .collect();
        let taken = Views {
            group_by: vec!["@cell".to_string(), "@pass".to_string()],
            series: vec!["@pass".to_string()],
            split_by: vec!["@pass".to_string(), "tier".to_string()],
        };
        let table = taken
            .for_kind(Kind::Table)
            .labels(Kind::Table, &views)
            .unwrap();
        assert_eq!(table.split_by, ["round", "tier"]);
        // `tier` and `round` are one value in each rendering.
        assert_eq!(table.keys, ["ds"]);

        let plot = taken
            .for_kind(Kind::Plot)
            .labels(Kind::Plot, &views)
            .unwrap();
        assert!(plot.keys.is_empty());
        assert_eq!(plot.split_by, ["round", "tier"]);

        let text = taken
            .for_kind(Kind::Text)
            .labels(Kind::Text, &views)
            .unwrap();
        assert_eq!(text, ItemLabels::default());

        let unknown = Views {
            split_by: vec!["@nowhere".to_string()],
            ..Default::default()
        };
        assert!(
            unknown
                .labels(Kind::Table, &views)
                .unwrap_err()
                .contains("@nowhere")
        );
    }

    #[test]
    fn a_view_in_a_pivot_is_refused() {
        let err = Views::default()
            .take_item_line(Kind::Table, "pivot: @cell")
            .unwrap_err();
        assert!(err.contains("`pivot:` names the view `@cell`"), "{err}");
    }

    #[test]
    fn each_kind_takes_its_own_of_a_cascade() {
        let mut all = Views::default();
        all.take_default("group_by", "@cell").unwrap();
        all.take_default("series", "@pass").unwrap();
        all.take_default("split_by", "@cell").unwrap();
        assert_eq!(
            all.for_kind(Kind::Table).item_lines(),
            ["group_by: @cell", "split_by: @cell"]
        );
        assert_eq!(
            all.for_kind(Kind::Plot).item_lines(),
            ["series: @pass", "split_by: @cell"]
        );
        assert!(all.for_kind(Kind::Text).is_empty());
        assert_eq!(all.referenced(), ["cell", "pass"]);
    }

    #[test]
    fn the_views_round_trip_through_the_session() {
        assert_eq!(from_stored(&to_stored(&views())).unwrap(), views());
    }
}
