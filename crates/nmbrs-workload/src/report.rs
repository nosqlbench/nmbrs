// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Unified `report:` block — plots and tables under one schema.
//!
//! See SRD-46 (`docs/SRD/46_reports.md`) for the authoritative
//! design. This module owns:
//!
//! - The data model: [`Report`] / [`ReportGroup`] / [`ReportItem`]
//!   / [`Kind`] / [`Style`].
//! - The directive-string tokenizer that splits a group's body
//!   into items keyed by leading `plot <name>` / `table <name>`.
//! - The JSON sub-block parser for `series ... {…}` style
//!   overrides (strict JSON only — relies on the existing rule
//!   that Polydat `{...}` is unambiguously not JSON).
//! - Style cascade helpers: `defaults` at workload root,
//!   `defaults` at group level, then per-item directives.
//!
//! The crate is parser-only. Renderers in `crates/nmbrs/src/plot_metrics.rs`
//! and the corresponding table renderer consume `ReportItem.body`
//! plus the resolved [`Style`] — they don't touch the raw YAML
//! again.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub mod document;
pub mod grammar_help;
pub mod heading;
pub mod present;
pub mod reference;
pub mod stat;
pub mod table_spec;
mod text_block;
pub mod views;
pub mod vocab;
pub use document::{Document, Frame, Headings};
pub use reference::ReferenceSeries;
pub use views::{ViewSet, Views};
pub use vocab::{
    AGG_FNS, ALL_DIRECTIVES, AXIS_SCALES, Directive, DirectiveTarget, KindMask, LINE_STYLES,
    MARKER_SHAPES, PALETTE_NAMES, ValueProvider, YamlForm, cli_flags_for, directive_by_cli_flag,
    directive_by_yaml_keyword, directives_for,
};

/// Top-level `report:` block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    /// Cross-cutting style + metadata defaults declared via the
    /// reserved `defaults:` mapping. Cascade into every group.
    #[serde(default)]
    pub defaults: Style,
    /// Groups in YAML declaration order. Each group's name becomes
    /// a markdown section heading; items render in body order.
    #[serde(default)]
    pub groups: Vec<ReportGroup>,
    /// The reserved `document:` key: title, frame and heading style
    /// of the files the report writes (SRD-116 §1).
    #[serde(default)]
    pub document: Document,
    /// The reserved `reference:` key: series the report's expressions
    /// read beside the session's own (SRD-116 §12).
    #[serde(default)]
    pub reference: Vec<ReferenceSeries>,
}

impl Report {
    /// Iterate every item across every group in declaration order.
    pub fn items(&self) -> impl Iterator<Item = &ReportItem> {
        self.groups.iter().flat_map(|g| g.items.iter())
    }

    /// Find an item by canonical name. Returns the first match in
    /// declaration order. Names should be unique within a `Report`
    /// (collisions are caught at parse time).
    pub fn find(&self, name: &str) -> Option<&ReportItem> {
        self.items().find(|i| i.name == name)
    }

    /// Merge a child's report into this one, by group name (SRD-72,
    /// SRD-108): a group this report lacks is appended, a group of the
    /// same name replaces this report's whole, a group declared `none`
    /// removes it, and `defaults` merge per directive with the child's
    /// winning.
    ///
    /// Returns warnings: a `none` group that names nothing to remove.
    /// An item name that ends up declared twice is an error, as it is
    /// within one document.
    pub fn merge_child(&mut self, child: Report) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        self.defaults.merge_from(&child.defaults);
        self.document.merge_from(&child.document);
        // A child's reference for a series replaces the inherited
        // one; the rest of each block stands.
        for series in child.reference {
            let same_labels = |a: &ReferenceSeries| {
                let (mut x, mut y) = (a.labels.clone(), series.labels.clone());
                x.sort();
                y.sort();
                a.name == series.name && x == y
            };
            match self.reference.iter().position(same_labels) {
                Some(i) => self.reference[i] = series,
                None => self.reference.push(series),
            }
        }
        for group in child.groups {
            let at = self.groups.iter().position(|g| g.name == group.name);
            match (at, group.removed) {
                (Some(i), true) => {
                    self.groups.remove(i);
                }
                (None, true) => warnings.push(format!(
                    "report.{}: `none` removes a group of that name, and none is inherited",
                    group.name
                )),
                (Some(i), false) => self.groups[i] = group,
                (None, false) => self.groups.push(group),
            }
        }
        self.check_names_and_stamp_order()?;
        Ok(warnings)
    }

    /// Drop every group declared `none`, returning a warning for each:
    /// in a document with nothing to inherit from, such a group removes
    /// nothing.
    pub fn drop_removed(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();
        self.groups.retain(|g| {
            if g.removed {
                warnings.push(format!(
                    "report.{}: `none` removes a group of that name, and none is inherited",
                    g.name
                ));
            }
            !g.removed
        });
        warnings
    }

    /// Enforce the one-name-per-item rule across every group, and
    /// stamp each item's declaration ordinal.
    ///
    /// A `file` directive is a scope onto an output file, not a named
    /// item (SRD-46 §"Shared file targets"), so the same filename in
    /// two groups is allowed; two labels for one file are not.
    fn check_names_and_stamp_order(&mut self) -> Result<(), String> {
        let mut seen: HashSet<String> = HashSet::new();
        // Stem to the item written `as` it: two would write one file.
        let mut stems: HashMap<String, String> = HashMap::new();
        let mut file_labels: HashMap<String, Option<String>> = HashMap::new();
        let mut ordinal: usize = 0;
        for group in &mut self.groups {
            for item in &mut group.items {
                if item.kind == Kind::File {
                    // Whichever group labels the file labels it; two
                    // that label it differently disagree.
                    let known = file_labels.entry(item.name.clone()).or_insert(None);
                    match (known.as_deref(), item.label.as_deref()) {
                        (Some(earlier), Some(here)) if earlier != here => {
                            return Err(format!(
                                "report.{}: file '{}' is labelled '{here}' here and '{earlier}' \
                                 earlier; a file has one label",
                                group.name, item.name
                            ));
                        }
                        (None, Some(_)) => *known = item.label.clone(),
                        _ => {}
                    }
                } else if !seen.insert(item.name.clone()) {
                    return Err(format!(
                        "duplicate report item name '{}' (within scope: workload root)",
                        item.name
                    ));
                }
                if let Some(stem) = &item.as_stem {
                    let here = format!("{} '{}'", item.kind.as_str(), item.name);
                    if let Some(earlier) = stems.insert(stem.clone(), here.clone()) {
                        return Err(format!(
                            "report.{}: {earlier} and {here} are both written `as {stem}`; \
                             two items cannot write one file",
                            group.name
                        ));
                    }
                }
                item.order = Some(ordinal);
                ordinal += 1;
            }
        }
        Ok(())
    }

    /// The report's items as a session stores them: each item's name
    /// and its persisted form, in declaration order.
    ///
    /// A `file` scope may be opened by several groups (SRD-116 §6),
    /// and is one file however many open it. It is stored once, with
    /// the label one of them gave it, so the file is titled the same
    /// from the session as from the workload.
    ///
    /// Each item is stored with the style the cascade gives it
    /// (SRD-46 "Persistence"): the session holds no `defaults`, and a
    /// render from the session has nothing else to read a style from.
    pub fn stored_items(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut labelled: Vec<String> = Vec::new();
        let cascaded: Vec<ReportItem> = self
            .groups
            .iter()
            .flat_map(|group| {
                group.items.iter().map(move |item| ReportItem {
                    style: self.stored_style(group, item),
                    ..item.clone()
                })
            })
            .collect();
        for item in &cascaded {
            if item.kind != Kind::File {
                out.push((item.name.clone(), item.to_yaml_directive_string()));
                continue;
            }
            match out.iter().position(|(name, _)| name == &item.name) {
                None => {
                    if item.label.is_some() {
                        labelled.push(item.name.clone());
                    }
                    out.push((item.name.clone(), item.to_yaml_directive_string()));
                }
                Some(at) if item.label.is_some() && !labelled.contains(&item.name) => {
                    labelled.push(item.name.clone());
                    out[at].1 = item.to_yaml_directive_string();
                }
                Some(_) => {}
            }
        }
        out
    }

    /// The style an item is stored with: what the cascade gives it,
    /// less what its kind does not take.
    ///
    /// A plot takes all of it. A table takes no line, width, marker or
    /// size. A stat takes its routing and the views that split its
    /// row. A text block and a file scope take their routing alone:
    /// a text's stored lines are its prose from the first line that
    /// is not an identity line, so a style line there would be read
    /// as prose.
    fn stored_style(&self, group: &ReportGroup, item: &ReportItem) -> Style {
        let cascade = self.effective_style(group, item);
        match item.kind {
            Kind::Plot => cascade,
            Kind::Table => Style {
                line: None,
                width: None,
                marker: None,
                size: None,
                ..cascade
            },
            // A stat takes its routing and what splits its row.
            Kind::Stat => Style {
                destinations: cascade.destinations,
                views: cascade.views,
                ..Style::default()
            },
            Kind::Text | Kind::File | Kind::Details => Style {
                destinations: cascade.destinations,
                ..Style::default()
            },
        }
    }

    /// Every text of the report that takes workload params
    /// (`{name}`): the document's title and subtitle, and each item's
    /// label, body and target file. They are filled when the report
    /// is rendered, so a param read only here is a param the
    /// workload uses.
    pub fn param_texts(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        out.extend(self.document.title.as_deref());
        out.extend(self.document.subtitle.as_deref());
        for item in self.items() {
            out.extend(item.label.as_deref());
            out.extend(item.target_file.as_deref());
            out.push(item.body.as_str());
        }
        out
    }

    /// Resolve the effective style for one item, walking the
    /// cascade: report defaults → group defaults → item directives.
    ///
    /// Of the views the cascade names (SRD-113) the item takes those
    /// of its kind: a table's `group_by`, a plot's `series`, and
    /// `split_by` for either.
    pub fn effective_style(&self, group: &ReportGroup, item: &ReportItem) -> Style {
        let mut s = self.defaults.clone();
        s.merge_from(&group.defaults);
        s.merge_from(&item.style);
        s.views = s.views.for_kind(item.kind);
        s
    }

    /// True when the report names a view anywhere (SRD-113).
    pub fn names_views(&self) -> bool {
        let names = |v: &Views| !v.referenced().is_empty();
        names(&self.defaults.views)
            || self
                .groups
                .iter()
                .any(|g| names(&g.defaults.views) || g.items.iter().any(|i| names(&i.style.views)))
    }

    /// Every table's name and body, the body with the labels of the
    /// views the table takes written into its `group_by:`
    /// ([`table_spec::under_view`]): the table as a renderer reads it.
    pub fn tables_under_views(&self, views: &ViewSet) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        for group in &self.groups {
            for item in group.items.iter().filter(|i| i.kind == Kind::Table) {
                let keys = self.effective_style(group, item).views.group_by;
                let labels = views::labels_of(&keys, views)
                    .map_err(|e| format!("report.{}: table '{}': {e}", group.name, item.name))?;
                out.push((
                    item.name.clone(),
                    table_spec::under_view(&item.body, &labels),
                ));
            }
        }
        Ok(out)
    }

    /// Check every `@<view>` the report names against the views the
    /// workload's scenarios declare (SRD-113). The error names the
    /// place and lists the views there are.
    pub fn check_views(&self, views: &ViewSet) -> Result<(), String> {
        let check = |place: String, named: &Views| -> Result<(), String> {
            match named
                .referenced()
                .into_iter()
                .find(|n| !views.contains_key(*n))
            {
                Some(name) => Err(format!("{place}: {}", views::unknown_view(name, views))),
                None => Ok(()),
            }
        };
        check("report.defaults".to_string(), &self.defaults.views)?;
        for group in &self.groups {
            check(
                format!("report.{}: `defaults`", group.name),
                &group.defaults.views,
            )?;
            for item in &group.items {
                let place = format!(
                    "report.{}: {} '{}'",
                    group.name,
                    item.kind.as_str(),
                    item.name
                );
                check(place.clone(), &item.style.views)?;
                // A table keyed by a view is read whole now that its
                // row labels are known.
                let keys = self.effective_style(group, item).views.group_by;
                if item.kind == Kind::Table && !keys.is_empty() {
                    let labels =
                        views::labels_of(&keys, views).map_err(|e| format!("{place}: {e}"))?;
                    table_spec::TableSpec::parse(&table_spec::under_view(&item.body, &labels))
                        .map_err(|e| format!("{place}: {e}"))?;
                }
            }
        }
        Ok(())
    }
}

/// One named container in `report:`. Holds zero or more items
/// plus group-level defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReportGroup {
    /// YAML key the group was declared under (e.g.
    /// `recall_block`). Used as the markdown section heading.
    pub name: String,
    /// Group-level style defaults (from `defaults <directives>`
    /// lines at the start of the group body). Cascade into every
    /// item in this group.
    #[serde(default)]
    pub defaults: Style,
    /// Items declared in this group, in body declaration order.
    #[serde(default)]
    pub items: Vec<ReportItem>,
    /// The group was declared with the value `none`: it holds no
    /// items and exists to remove the group of the same name that a
    /// parent (`extends:`) or a blueprint (`implements:`) declares.
    /// [`Report::merge_child`] consumes it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// One renderable report item — either a plot or a table.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReportItem {
    /// `plot` or `table`.
    pub kind: Kind,
    /// Canonical name (the token after `plot` / `table`).
    pub name: String,
    /// Display label (`label "..."`). Falls back to a prettified
    /// form of `name` when absent.
    #[serde(default)]
    pub label: Option<String>,
    /// Output-filename stem (`as <stem>`). When absent, default
    /// is `plot_<name>` / `table_<name>` derived at render time.
    #[serde(default)]
    pub as_stem: Option<String>,
    /// Per-item style overrides parsed from the directive body.
    #[serde(default)]
    pub style: Style,
    /// Raw spec body — the directive lines following the
    /// `<kind> <name>` line, with `as`/`label`/style directives
    /// stripped out (they live on the [`ReportItem`] / [`Style`]
    /// fields). Renderers parse this exactly the way they parse
    /// the legacy CLI spec strings.
    #[serde(default)]
    pub body: String,
    /// Output file this item flows into when the markdown
    /// assembler runs. `None` ⇒ default `summary.md`. Set by a
    /// preceding `file <filename>` directive in the same group.
    /// Resolved at parse time so consumers don't need to walk
    /// the group order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_file: Option<String>,
    /// Declaration ordinal across the whole `report:` block,
    /// stamped by [`parse_report`] and persisted as an
    /// `order <n>` directive line, so a db-sourced render
    /// (`report.<name>` metadata rows, which iterate in key
    /// order) can restore declaration order. `serde(skip)`:
    /// positional metadata derived at parse, not document
    /// content.
    #[serde(skip)]
    pub order: Option<usize>,
    /// Plot-only directive: when `true`, the renderer
    /// emits a companion table immediately after the plot
    /// in the same markdown file, sharing the plot's
    /// underlying query data. The companion table reuses
    /// the plot's name with a `_table` suffix for its
    /// anchor and figure-numbering slot, so users can
    /// link to either view independently.
    ///
    /// Set via `with-table: true` in the plot's body.
    /// No-op for `Kind::Table` and other non-plot items.
    /// Default `false` — plots without an explicit toggle
    /// keep their existing single-image behaviour.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_table: bool,
    /// Plot-only directive: when non-empty, the renderer
    /// emits one companion table per distinct value tuple
    /// of the listed label keys. Each table is filtered to
    /// rows whose labels match that tuple, and gets its own
    /// markdown section / standalone file named with the
    /// tuple values appended.
    ///
    /// Set via `with-tables: [label1, label2, …]` in the
    /// plot body. Independent of (and composes with)
    /// `with-table: true` — the singular form still emits
    /// a single un-faceted table when set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub with_tables: Vec<String>,
    /// Stat-only: the row of stats the item is in, as the name of the
    /// row's first stat (SRD-116 §4). Set when the report is parsed,
    /// from the stats that stand together in a group, and stored as a
    /// `row <name>` line, so that a row read back from a session one
    /// stat at a time is the row the workload declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
}

/// Kind discriminator. Identifies which renderer owns the item.
///
/// `Plot` and `Table` are figures — they carry data and get a
/// figure number. `Stat` is one number, shown in a row with the
/// stats beside it (SRD-116 §4); it carries data and is not a
/// figure. `Text` is markdown prose; `File` is a scope
/// directive that switches subsequent items' output file.
/// `Details` is an auto-injected session-context block (the
/// runner emits one to every target markdown file at end-of-
/// run; users can also declare it explicitly to control its
/// position). Only Plot and Table participate in figure
/// numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum Kind {
    #[default]
    Plot,
    Table,
    Text,
    File,
    Details,
    Stat,
}

impl Kind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Kind::Plot => "plot",
            Kind::Table => "table",
            Kind::Stat => "stat",
            Kind::Text => "text",
            Kind::File => "file",
            Kind::Details => "details",
        }
    }

    /// True for kinds that contribute a figure to the report
    /// (plot, table). Used by the figure-numbering pass.
    pub fn is_figure(&self) -> bool {
        matches!(self, Kind::Plot | Kind::Table)
    }
}

/// SRD-46 output destination for a rendered report item.
///
/// The set is declared with `to <dest>[, <dest>…]` and rides the
/// style cascade (report defaults → group defaults → item), so a
/// whole report can be routed in one line. An inner declaration
/// REPLACES an outer one rather than unioning with it — routing
/// you can't take back would make the outer default a trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Destination {
    /// The session directory: standalone artifact + markdown
    /// upsert. The default when nothing is declared.
    SessionDir,
    /// The console form on stdout. Never implied — see
    /// [`vocab::DESTINATION_NAMES`].
    Stdout,
    /// The console form on stderr.
    Stderr,
    /// The item's part of the HTML document of its report file
    /// (SRD-116 §7).
    Html,
    /// Render nothing.
    None,
}

impl Destination {
    /// Parse one destination name — exactly one of
    /// [`vocab::DESTINATION_NAMES`], case-sensitive.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim() {
            "sessiondir" => Self::SessionDir,
            "stdout" => Self::Stdout,
            "stderr" => Self::Stderr,
            "html" => Self::Html,
            "none" => Self::None,
            _ => return None,
        })
    }

    /// Retired destination spellings and the name that replaced
    /// each; an error names the replacement, never accepts it.
    fn retired_replacement(s: &str) -> Option<&'static str> {
        match s {
            "session" | "session_dir" => Some("sessiondir"),
            "off" => Some("none"),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionDir => "sessiondir",
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Html => "html",
            Self::None => "none",
        }
    }

    /// Parse a comma- (or whitespace-) separated destination
    /// list. `none` anywhere in the list wins outright: it is a
    /// suppression, not a peer.
    pub fn parse_list(s: &str) -> Result<Vec<Self>, String> {
        let mut out: Vec<Self> = Vec::new();
        for tok in s.split([',', ' ', '\t']).filter(|t| !t.trim().is_empty()) {
            let tok = tok.trim();
            let d = Self::parse(tok).ok_or_else(|| match Self::retired_replacement(tok) {
                Some(canonical) => format!("destination '{tok}' — write '{canonical}'"),
                None => format!(
                    "unknown destination '{tok}' — expected one of: {}",
                    vocab::DESTINATION_NAMES.join(", ")
                ),
            })?;
            if !out.contains(&d) {
                out.push(d);
            }
        }
        // `none` suppresses delivery; beside a real destination it
        // would silently cancel it, so the mix is an error.
        if out.contains(&Self::None) && out.len() > 1 {
            return Err("`to: none` suppresses delivery and can't be combined with \
                 other destinations — write `none` alone, or drop it"
                .to_string());
        }
        if out.is_empty() {
            return Err(format!(
                "`to` needs at least one destination — expected one of: {}",
                vocab::DESTINATION_NAMES.join(", ")
            ));
        }
        Ok(out)
    }
}

/// Style and figure-metadata bag. Every field optional; cascade
/// is "first non-`None` wins outer-to-inner".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Style {
    /// Palette name or numeric index (`"wong"`, `"3"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub palette: Option<String>,
    /// Line-dash style: `solid`, `dashed`, `dotted`, `dashdot`,
    /// `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// Stroke width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// Marker shape: `none`, `circle`, `square`, `triangle`,
    /// `diamond`, `plus`, `cross`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// Marker radius in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    /// Hex color override (`#RRGGBB`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Figure width in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure_width: Option<u32>,
    /// Figure height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure_height: Option<u32>,
    /// Per-series JSON sub-block overrides keyed by the
    /// `<key>=<value>` discriminator after the `series` directive.
    /// Values are arbitrary JSON objects; renderers consume the
    /// fields they recognise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<SeriesOverride>,
    /// SRD-46 output routing (`to stdout, sessiondir`). `None`
    /// means "not declared at this level" — the cascade keeps
    /// looking outward, and the render entry point supplies the
    /// default when nothing declared it anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destinations: Option<Vec<Destination>>,
    /// The views this level names in `group_by`, `series` and
    /// `split_by` (SRD-113). Unlike every other field these add up
    /// through the cascade: an inner level's come after an outer's.
    #[serde(default, skip_serializing_if = "Views::is_empty")]
    pub views: Views,
}

/// One `series <key>=<value> {...}` directive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesOverride {
    /// Discriminator key (e.g. `profile`).
    pub key: String,
    /// Discriminator value (e.g. `hnsw`).
    pub value: String,
    /// Style overrides — strict JSON object verbatim, parsed
    /// into a Style at apply time.
    pub style: Style,
}

impl ReportItem {
    /// Render this item back to its canonical YAML directive
    /// form — the same string shape the workload-YAML parser
    /// in `parse_group` consumes. Round-trips:
    /// `parse_group(... item.to_yaml_directive_string() ...) == item`.
    ///
    /// The output is one or more lines:
    ///
    /// ```text
    /// plot <name>
    ///   as <stem>
    ///   label "<label>"
    ///   palette=<v>
    ///   line=<v> width=<n> marker=<v> size=<n> color=<#hex>
    ///   <body lines verbatim>
    ///   series <key>=<val> {<json>}
    /// ```
    ///
    /// Order matches [`vocab::ALL_DIRECTIVES`] so the
    /// round-trip is stable. Style fields that are `None` are
    /// omitted; the body is appended verbatim (it carries the
    /// renderer-consumed `over` / `by` / `where` / `agg` /
    /// `xlabel` / etc. lines).
    pub fn to_yaml_directive_string(&self) -> String {
        let mut out = String::new();
        // Header line: `<kind> <name>`. `Details` items also
        // round-trip; `File` directives use their target stem
        // as the "name" (a `file <stem>` line).
        out.push_str(self.kind.as_str());
        out.push(' ');
        out.push_str(&self.name);
        // Text headers need the trailing colon: it is the parser's
        // "named" signal (a bare `text <word>` line is the legacy
        // anonymous single-line body form). Without it the
        // round-trip anonymized the item and leaked the name into
        // the rendered prose.
        if matches!(self.kind, Kind::Text) {
            out.push(':');
        }
        out.push('\n');

        // `as <stem>` and `label "<text>"` come first when
        // present — the reader expects identity directives
        // before the per-renderer body.
        if let Some(stem) = &self.as_stem {
            out.push_str("  as ");
            out.push_str(stem);
            out.push('\n');
        }
        // A label is what lies between the first quote and the last
        // (`parse_quoted_or_bare`), so it is written as it is: a quote
        // or a backslash within it is part of it, and an escape would
        // be read back as two characters.
        if let Some(label) = &self.label {
            out.push_str("  label \"");
            out.push_str(label);
            out.push_str("\"\n");
        }
        if let Some(target) = &self.target_file {
            out.push_str("  target ");
            out.push_str(target);
            out.push('\n');
        }
        // Routing travels with the item so a persisted item
        // replayed by `nmbrs report` lands where it was declared
        // to land, not where the replaying command defaults.
        if let Some(dests) = &self.style.destinations {
            out.push_str("  to ");
            out.push_str(
                &dests
                    .iter()
                    .map(|d| d.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push('\n');
        }
        if let Some(order) = self.order {
            out.push_str("  order ");
            out.push_str(&order.to_string());
            out.push('\n');
        }
        if let Some(row) = &self.row {
            out.push_str("  row ");
            out.push_str(row);
            out.push('\n');
        }
        if self.with_table {
            out.push_str("  with-table true\n");
        }
        if !self.with_tables.is_empty() {
            out.push_str("  with-tables [");
            out.push_str(&self.with_tables.join(", "));
            out.push_str("]\n");
        }

        // Style scalars in declaration order from the vocab
        // registry. Each is `<key>=<value>` on its own line —
        // matches the existing parser's `apply_one_style_kv`
        // contract.
        for line in self.style.scalar_directive_lines() {
            out.push_str("  ");
            out.push_str(&line);
            out.push('\n');
        }
        // The views the item takes (SRD-113), as an item writes them.
        // A table's own `group_by:` and a plot's own `series:` are in
        // the body, below, with the labels they name.
        for line in self.style.views.item_lines() {
            out.push_str("  ");
            out.push_str(&line);
            out.push('\n');
        }

        // Body lines (over / by / where / agg / xlabel / etc.)
        // are passed through verbatim. The body is already in
        // the canonical form the renderer expects. A text body is
        // prose: its blank lines and the indentation of its lines
        // are part of it (SRD-116 §14), and they are written under
        // the item's two spaces so that they read back as its body.
        if !self.body.trim().is_empty() {
            let is_text = matches!(self.kind, Kind::Text);
            for line in self.body.split('\n') {
                if line.trim().is_empty() {
                    if is_text {
                        out.push('\n');
                    }
                    continue;
                }
                out.push_str("  ");
                out.push_str(if is_text { line } else { line.trim_start() });
                out.push('\n');
            }
        }

        // Per-series sub-blocks. Use the brace-free directive
        // form (`series profile=hnsw line=dashed`) when only
        // simple key=value scalars are involved; fall back to
        // the JSON form for completeness when the series style
        // carries series-style fields that don't survive the
        // simple form (today they all do, but reserved for
        // future extension).
        for s in &self.style.series {
            out.push_str("  style ");
            out.push_str(&s.key);
            out.push('=');
            out.push_str(&s.value);
            for line in s.style.scalar_directive_lines() {
                out.push(' ');
                out.push_str(&line);
            }
            out.push('\n');
        }

        out
    }
}

impl Style {
    /// Render the scalar (non-series) fields of this style
    /// as a list of `key=value` directive lines, in the
    /// canonical [`vocab::ALL_DIRECTIVES`] order. Used by
    /// [`ReportItem::to_yaml_directive_string`] and by
    /// the `series` sub-block renderer.
    ///
    /// `None` fields are skipped; only fields whose vocab
    /// `target` is [`vocab::DirectiveTarget::StyleField`]
    /// are emitted.
    pub fn scalar_directive_lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        for d in vocab::ALL_DIRECTIVES {
            if !matches!(d.target, vocab::DirectiveTarget::StyleField) {
                continue;
            }
            let value: Option<String> = match d.yaml_directive {
                "palette" => self.palette.clone(),
                "line" => self.line.clone(),
                "width" => self.width.map(|v| v.to_string()),
                "marker" => self.marker.clone(),
                "size" => self.size.map(|v| v.to_string()),
                "color" => self.color.clone(),
                "figure_width" => self.figure_width.map(|v| v.to_string()),
                "figure_height" => self.figure_height.map(|v| v.to_string()),
                _ => None,
            };
            if let Some(v) = value {
                out.push(format!("{}={}", d.yaml_directive, v));
            }
        }
        out
    }

    /// Merge `other` into `self`: every `Some(_)` field in `other`
    /// overrides the corresponding field in `self`. Used to walk
    /// the cascade outer → inner.
    pub fn merge_from(&mut self, other: &Style) {
        if other.palette.is_some() {
            self.palette = other.palette.clone();
        }
        if other.line.is_some() {
            self.line = other.line.clone();
        }
        if other.width.is_some() {
            self.width = other.width;
        }
        if other.marker.is_some() {
            self.marker = other.marker.clone();
        }
        if other.size.is_some() {
            self.size = other.size;
        }
        if other.color.is_some() {
            self.color = other.color.clone();
        }
        if other.figure_width.is_some() {
            self.figure_width = other.figure_width;
        }
        if other.figure_height.is_some() {
            self.figure_height = other.figure_height;
        }
        if !other.series.is_empty() {
            for s in &other.series {
                self.series
                    .retain(|t| !(t.key == s.key && t.value == s.value));
                self.series.push(s.clone());
            }
        }
        // Routing REPLACES rather than unions: an item declaring
        // `to stdout` means stdout, not "stdout on top of
        // whatever the group defaulted to".
        if other.destinations.is_some() {
            self.destinations = other.destinations.clone();
        }
        // Views add up: the outer level's labels come first.
        self.views.add(&other.views);
    }

    /// The declared destination set, or `default_to` when no
    /// level of the cascade declared one. Callers pass the
    /// default their entry point implies — files-only for
    /// automatic end-of-run rendering, files+stdout for an
    /// explicit `nmbrs report` invocation.
    pub fn destinations_or(&self, default_to: &[Destination]) -> Vec<Destination> {
        match &self.destinations {
            Some(d) => d.clone(),
            None => default_to.to_vec(),
        }
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Reserved directive keywords. Used to:
/// (1) reject group child keys that collide with directive names
///     (warn / error in strict mode),
/// (2) detect when a directive line is the start of a new item
///     (`plot`, `table`) vs a continuation directive.
const STYLE_DIRECTIVE_KEYWORDS: &[&str] = &[
    "palette",
    "line",
    "width",
    "marker",
    "size",
    "color",
    "figure_width",
    "figure_height",
    "style",
    "label",
    "as",
    "to",
];

const ITEM_KIND_KEYWORDS: &[&str] = &["plot", "table", "stat", "text", "file"];

const ALL_RESERVED_DIRECTIVES: &[&str] = &[
    "defaults",
    "plot",
    "table",
    "text",
    "file",
    "palette",
    "line",
    "width",
    "marker",
    "size",
    "color",
    "figure_width",
    "figure_height",
    "style",
    "label",
    "as",
    "to",
];

/// Parse a `report:` value (a YAML mapping) into a [`Report`].
///
/// Errors describe the offending input precisely; warnings (e.g.
/// empty groups, kind-mismatched directives) are collected
/// alongside so callers can decide whether to surface or promote
/// to errors under strict mode.
pub fn parse_report(value: &serde_json::Value) -> Result<ParsedReport, String> {
    let map = value
        .as_object()
        .ok_or_else(|| "report: must be a mapping".to_string())?;

    let mut report = Report::default();
    let mut warnings: Vec<String> = Vec::new();
    // Global counter for anonymous text item naming so the
    // round-trip identity (`report.<name>` keys) stays unique
    // across the whole document, not just within one group.
    let mut text_counter: usize = 0;

    // `defaults` first, wherever it is written: whether a view keys
    // every table decides how a table's `key` blocks are checked.
    if let Some(v) = map.get("defaults") {
        report.defaults = parse_style_mapping(v).map_err(|e| format!("report.defaults: {e}"))?;
    }
    let keyed_above = !report.defaults.views.group_by.is_empty();

    for (key, v) in map {
        let key: &str = key.as_str();
        if key == "defaults" {
            continue;
        }
        // `document` and `reference` are reserved beside `defaults`
        // (SRD-116 §1, §12). Neither is a group: `document` is a
        // mapping, and `reference` is series, not items.
        if key == "document" {
            if v.is_string() {
                return Err(
                    "report.document: `document` is a reserved key holding a mapping of title, subtitle, frame and headings; it cannot name a group"
                        .to_string(),
                );
            }
            report.document = Document::parse(v).map_err(|e| format!("report.document: {e}"))?;
            continue;
        }
        if key == "reference" {
            let text = v.as_str().ok_or_else(|| {
                "report.reference: `reference` is a reserved key holding series, one per line (`name{label=\"value\"} number`); it cannot name a group"
                    .to_string()
            })?;
            report.reference =
                reference::parse_reference(text).map_err(|e| format!("report.reference: {e}"))?;
            continue;
        }
        if STYLE_DIRECTIVE_KEYWORDS.contains(&key) {
            warnings.push(format!(
                "report.{key}: bare directive keyword used as a group name; \
                 nest under `defaults:` to set as a default, or rename the group"
            ));
        }

        let body = match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Null => String::new(),
            _ => {
                return Err(format!(
                    "report.{key}: must be a string (single-line or block scalar) \
                 of directive lines starting with `plot` / `table`"
                ));
            }
        };

        if body.trim() == "none" {
            report.groups.push(ReportGroup {
                name: key.to_string(),
                removed: true,
                ..ReportGroup::default()
            });
            continue;
        }

        let group = parse_group(key, &body, keyed_above, &mut warnings, &mut text_counter)?;
        if group.items.is_empty() {
            warnings.push(format!(
                "report.{key}: empty group (no `plot` or `table` items)"
            ));
        }
        report.groups.push(group);
    }

    // One name per item, and the declaration ordinal across the whole
    // block. The persisted form (`order <n>`) carries the ordinal
    // through the db so `nmbrs report` renders items in declaration
    // order even when the metadata rows iterate alphabetically by key.
    report.check_names_and_stamp_order()?;

    Ok(ParsedReport { report, warnings })
}

/// Result of parsing a `report:` block. Warnings are non-fatal
/// in normal mode; callers running under SRD-15 strict mode
/// should promote them to errors.
#[derive(Debug, Clone, Default)]
pub struct ParsedReport {
    pub report: Report,
    pub warnings: Vec<String>,
}

/// Parse a single persisted-form report item — header line
/// (`<kind> <name>`) followed by indented directive lines, as
/// produced by [`ReportItem::to_yaml_directive_string`]. Used by
/// the session-db fallback path in `nmbrs report` so the
/// directive-form knowledge lives in one place.
pub fn parse_persisted_item(body: &str) -> Result<ReportItem, String> {
    let mut warnings: Vec<String> = Vec::new();
    let mut text_counter: usize = 0;
    let group = parse_group(
        "__persisted__",
        body,
        false,
        &mut warnings,
        &mut text_counter,
    )?;
    group
        .items
        .into_iter()
        .next()
        .ok_or_else(|| "persisted report item body did not yield any item".to_string())
}

/// Parse one group's body.
///
/// `keyed_above` says the workload's `defaults` name a view in
/// `group_by` (SRD-113), which every table of the group then takes.
fn parse_group(
    name: &str,
    body: &str,
    keyed_above: bool,
    warnings: &mut Vec<String>,
    text_counter: &mut usize,
) -> Result<ReportGroup, String> {
    let mut group = ReportGroup {
        name: name.to_string(),
        ..Default::default()
    };
    let mut current: Option<PartialItem> = None;
    // The indentation of a table's `query: >-` line while the lines
    // indented under it are still being joined to it.
    let mut folded: Option<usize> = None;
    // Active output file scope (set by a `file <filename>` line).
    // Items declared after a `file` directive inherit this until
    // the next `file` directive in the same group.
    let mut current_file: Option<String> = None;

    let emit = |partial: PartialItem,
                target_file: &Option<String>,
                group: &mut ReportGroup,
                warnings: &mut Vec<String>|
     -> Result<(), String> {
        let keyed = keyed_above || !group.defaults.views.group_by.is_empty();
        let mut item = partial.finalize(keyed, warnings)?;
        if item.target_file.is_none() {
            item.target_file = target_file.clone();
        }
        // A stat joins the row of the stat it follows, or begins one.
        // One read back from a session says which row it is in.
        if item.kind == Kind::Stat && item.row.is_none() {
            stat::join_row(&mut item, group.items.last(), &group.name)
                .map_err(|e| format!("report.{}: stat '{}': {e}", group.name, item.name))?;
        }
        group.items.push(item);
        Ok(())
    };

    for (lineno, raw_line) in body.lines().enumerate() {
        // A text block owns the lines indented under it, and they
        // are prose: no comment is stripped from them and no word
        // in them starts an item (SRD-116 §14).
        if let Some(p) = current.as_mut().filter(|p| p.kind == Kind::Text) {
            if raw_line.trim().is_empty() {
                p.body_raw.push(String::new());
                continue;
            }
            if text_block::indent_of(raw_line) > p.indent {
                p.body_raw.push(raw_line.to_string());
                continue;
            }
        }
        // Strip `#` line comments (SRD-46) before parsing —
        // honours quoted strings so `label "see #1 above"`
        // survives.
        let stripped = strip_line_comment(raw_line);
        let line = stripped.trim();
        if line.is_empty() {
            continue;
        }
        let line_no = lineno + 1;

        // A table's `query: >-` owns the lines indented under it:
        // they are one expression, joined by spaces (SRD-116 §2). No
        // word in them starts an item or a directive.
        if let Some(indent) = folded {
            if text_block::indent_of(raw_line) > indent
                && let Some(query) = current.as_mut().and_then(|p| p.directives.last_mut())
            {
                query.push(' ');
                query.push_str(line);
                continue;
            }
            folded = None;
        }

        // `defaults <directives>` — group-level defaults. Only
        // valid before any item starts (since otherwise the
        // intent is ambiguous: do they apply to subsequent items
        // only? to all items? we pick "before-first-item" so
        // there's exactly one place defaults can land).
        if let Some(rest) = strip_directive_keyword(line, "defaults") {
            if current.is_some() {
                return Err(format!(
                    "report.{name}:{line_no}: `defaults` must precede the first \
                     item in the group"
                ));
            }
            apply_defaults_line(rest, &mut group.defaults)
                .map_err(|e| format!("report.{name}:{line_no}: {e}"))?;
            continue;
        }

        // `<kind> <args>` — start of new item.
        if let Some((kind, rest)) = strip_kind_keyword(line) {
            if let Some(prev) = current.take() {
                emit(prev, &current_file, &mut group, warnings)?;
            }
            match kind {
                Kind::Plot | Kind::Table | Kind::Stat => {
                    let mut tokens = rest.splitn(2, char::is_whitespace);
                    let raw_item_name =
                        tokens.next().filter(|s| !s.is_empty()).ok_or_else(|| {
                            format!(
                                "report.{name}:{line_no}: `{}` must be followed by a name",
                                kind.as_str()
                            )
                        })?;
                    // Allow trailing `:` on the block header
                    // (`plot recall_vs_qps:`) for visual parity with
                    // the body's `name: value` directives. The
                    // colon is a delimiter — strip it before the
                    // reserved-keyword check so `plot text:` still
                    // sees the name as `text`.
                    let item_name = raw_item_name.strip_suffix(':').unwrap_or(raw_item_name);
                    if item_name.is_empty() {
                        return Err(format!(
                            "report.{name}:{line_no}: `{}` must be followed by a name",
                            kind.as_str()
                        ));
                    }
                    if ALL_RESERVED_DIRECTIVES.contains(&item_name) {
                        return Err(format!(
                            "report.{name}:{line_no}: item name '{item_name}' \
                             collides with a reserved directive keyword"
                        ));
                    }
                    // What follows the name on the header line is a
                    // line of the item (`stat hits label "Depth":`).
                    // The colon that ends a header is the header's.
                    let trailing = tokens.next().unwrap_or("").trim();
                    let trailing = trailing.strip_suffix(':').unwrap_or(trailing).trim_end();
                    let mut p = PartialItem::new(kind, item_name, name.to_string(), line_no);
                    if !trailing.is_empty() {
                        p.directives.push(trailing.to_string());
                    }
                    current = Some(p);
                }
                Kind::Text => {
                    // Three surface forms for a `text` block:
                    //   text <body>                              — anonymous, body on this line
                    //   text <name>[:]                           — named, body on continuation lines
                    //   text <name> label "<label>"[:]           — named, with the words of its heading
                    //
                    // The trailing `:` (per the new uniform
                    // `name: value` style) is decorative and
                    // gets stripped before the name is captured.
                    // A bare `text` with no first token degrades
                    // to the anonymous auto-name form, preserving
                    // the legacy single-line shape.
                    let rest = rest.trim();
                    // Strip the trailing block-header colon from
                    // the WHOLE line before tokenising, so it
                    // doesn't get sucked into the `as "..."`
                    // alias as `"...":`.
                    let body = rest.strip_suffix(':').unwrap_or(rest).trim_end();
                    let header_has_colon = body.len() < rest.len();
                    let mut tokens = body.splitn(2, char::is_whitespace);
                    let first = tokens.next().unwrap_or("").trim();
                    let after = tokens.next().unwrap_or("").trim();
                    // Decide between named and anonymous. A `text`
                    // block is named only when the author opted in
                    // with a positive signal:
                    //   - a trailing `:` on the header line, or
                    //   - a `label "<label>"` clause.
                    // A bare `text <word>` line stays anonymous —
                    // it's the legacy "single-line text body"
                    // shape (preserves `text First` / `text Second`
                    // auto-numbering tests + workloads in the wild).
                    // `as` was the heading's word here until 2026-12-30;
                    // it is the file stem of a figure and nothing else.
                    if is_bare_text_name(first)
                        && let Some(old) = strip_directive_keyword(after, "as")
                    {
                        return Err(format!(
                            "report.{name}:{line_no}: `as` names the file a plot or a table is \
                             written to; the words of a heading are `label`. Write \
                             `text {first} label {}:`",
                            old.trim()
                        ));
                    }
                    let has_label = strip_directive_keyword(after, "label").is_some();
                    let looks_named = !first.is_empty()
                        && is_bare_text_name(first)
                        && (header_has_colon || has_label);
                    let (item_name, alias) = if looks_named {
                        let alias =
                            strip_directive_keyword(after, "label").map(parse_quoted_or_bare);
                        (first.to_string(), alias)
                    } else {
                        // Anonymous — auto-name globally so the
                        // persistence round-trip keeps unique
                        // `report.<name>` keys.
                        *text_counter += 1;
                        let auto = format!("text_{:03}", *text_counter);
                        (auto, None)
                    };
                    let mut p = PartialItem::new(Kind::Text, &item_name, name.to_string(), line_no);
                    p.indent = text_block::indent_of(raw_line);
                    if let Some(label) = alias {
                        p.directives.push(format!("label {label}"));
                    } else if !looks_named && !rest.is_empty() {
                        // Anonymous: keep the original-line body
                        // as a directive (legacy shape).
                        p.directives.push(rest.to_string());
                    }
                    current = Some(p);
                }
                Kind::File => {
                    // `file <filename> [label <label>]` — switches
                    // the active output file. The directive is
                    // also persisted as a Kind::File item so the
                    // listing surface can show it; no body
                    // attaches.
                    let mut tokens = rest.splitn(2, char::is_whitespace);
                    let filename = tokens
                        .next()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!(
                                "report.{name}:{line_no}: `file` must be followed by a filename"
                            )
                        })?
                        .to_string();
                    let trailing = tokens.next().unwrap_or("");
                    let mut p = PartialItem::new(Kind::File, &filename, name.to_string(), line_no);
                    // An optional `label '<label>'` on the same line
                    // goes to finalize through the directive list,
                    // whose `label` extractor reads quoted strings.
                    // `as` was the label's word here until 2026-12-30;
                    // it is the file stem of a figure and nothing else.
                    if !trailing.trim().is_empty() {
                        let trailing = trailing.trim();
                        if let Some(old) = strip_directive_keyword(trailing, "as") {
                            return Err(format!(
                                "report.{name}:{line_no}: `as` names the file a plot or a table \
                                 is written to; the words that title a file are `label`. Write \
                                 `file {filename} label {}`",
                                old.trim()
                            ));
                        }
                        p.directives.push(trailing.to_string());
                    }
                    current_file = Some(filename);
                    current = Some(p);
                }
                Kind::Details => {
                    // Auto-injected at end-of-run; explicit
                    // `details` declarations are accepted so the
                    // author can pin position. Body is whatever
                    // the assembler decides — usually empty
                    // when declared explicitly (the runtime
                    // fills it in).
                    let mut p =
                        PartialItem::new(Kind::Details, "details", name.to_string(), line_no);
                    if !rest.trim().is_empty() {
                        p.directives.push(rest.to_string());
                    }
                    current = Some(p);
                }
            }
            continue;
        }

        // Continuation directive line for the current item.
        match current.as_mut() {
            Some(p) if p.kind == Kind::Text => {
                return Err(format!(
                    "report.{name}:{line_no}: `{line}` follows text '{}' at the text's own \
                     indentation. A text body is indented under its `text` line, and a line \
                     that is not starts an item (plot / table / stat / text / file)",
                    p.name
                ));
            }
            Some(p) => match table_spec::folded_query_head(line) {
                Some(head) if matches!(p.kind, Kind::Table | Kind::Stat) => {
                    p.directives.push(head.to_string());
                    folded = Some(text_block::indent_of(raw_line));
                }
                _ => p.directives.push(line.to_string()),
            },
            None => {
                return Err(format!(
                    "report.{name}:{line_no}: directive `{line}` precedes any \
                 kind keyword (plot / table / stat / text / file)"
                ));
            }
        }
    }

    if let Some(p) = current.take() {
        emit(p, &current_file, &mut group, warnings)?;
    }
    Ok(group)
}

struct PartialItem {
    kind: Kind,
    name: String,
    group: String,
    line_no: usize,
    directives: Vec<String>,
    /// How far the item's own line is indented. A text block's body
    /// is the lines indented more deeply than this.
    indent: usize,
    /// A text block's body lines, as written.
    body_raw: Vec<String>,
}

impl PartialItem {
    fn new(kind: Kind, name: &str, group: String, line_no: usize) -> Self {
        Self {
            kind,
            name: name.to_string(),
            group,
            line_no,
            directives: Vec::new(),
            indent: 0,
            body_raw: Vec::new(),
        }
    }

    /// Pull `label` / `as` / style directives out of the directive
    /// body. Anything else is left in `body` for the kind-specific
    /// renderer to consume.
    ///
    /// `keyed_above` says a `defaults` above the item names a view in
    /// `group_by`. A table under one, or one that names a view itself,
    /// has row labels its body does not hold yet, so the rule that a
    /// `key` block names a row label is checked when the views are
    /// known ([`Report::check_views`]) and not here.
    fn finalize(self, keyed_above: bool, warnings: &mut Vec<String>) -> Result<ReportItem, String> {
        let mut item = ReportItem {
            kind: self.kind,
            name: self.name.clone(),
            label: None,
            as_stem: None,
            style: Style::default(),
            body: String::new(),
            target_file: None,
            order: None,
            with_table: false,
            with_tables: Vec::new(),
            row: None,
        };

        // A stat holds a column's fields and the few lines about the
        // item itself (SRD-116 §4); nothing else is taken from it.
        if matches!(self.kind, Kind::Stat) {
            stat::finalize(&mut item, &self.directives).map_err(|e| {
                format!(
                    "report.{}:{}: stat '{}': {e}",
                    self.group, self.line_no, self.name
                )
            })?;
            return Ok(item);
        }

        // Text items: the body is markdown, taken as written
        // (SRD-116 §14). The lines of the item's own header come
        // first: the label of `text <name> label "<label>"`, or the
        // prose of the single-line form. Then the block's indented
        // lines, whose head may carry the identity directives the
        // stored form writes there: `label`, `to`, `target <file>`
        // (one token, so prose that begins with the word stays
        // prose) and `order <n>`. From the first line of prose on,
        // every line is prose.
        if matches!(self.kind, Kind::Text) {
            let mut body_lines: Vec<String> = Vec::new();
            for line in &self.directives {
                match strip_directive_keyword(line.trim(), "label") {
                    Some(rest) => item.label = Some(parse_quoted_or_bare(rest)),
                    None => body_lines.push(line.trim().to_string()),
                }
            }
            let mut head = 0usize;
            for line in &self.body_raw {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    head += 1;
                    continue;
                }
                if let Some(rest) = strip_directive_keyword(trimmed, "label") {
                    item.label = Some(parse_quoted_or_bare(rest));
                } else if let Some(rest) = strip_directive_keyword(trimmed, "to") {
                    item.style.destinations = Some(
                        Destination::parse_list(rest)
                            .map_err(|e| format!("text '{}': {e}", self.name))?,
                    );
                } else if let Some(rest) = strip_directive_keyword(trimmed, "target")
                    .map(str::trim)
                    .filter(|r| !r.is_empty() && !r.contains(char::is_whitespace))
                {
                    item.target_file = Some(rest.to_string());
                } else if let Some(n) = strip_directive_keyword(trimmed, "order")
                    .and_then(|r| r.trim().parse::<usize>().ok())
                {
                    item.order = Some(n);
                } else {
                    break;
                }
                head += 1;
            }
            body_lines.extend(text_block::dedent(&self.body_raw[head..]));
            // A text item is one section of the report, under a
            // second-level heading that nmbrs writes from its label.
            // A first- or second-level heading inside the body would
            // end that section in the rendered file, so the body's
            // own headings start at the third level.
            if let Some(line) = body_lines
                .iter()
                .find(|l| l.starts_with("# ") || l.starts_with("## "))
            {
                return Err(format!(
                    "report.{}:{}: text '{}': `{line}` is a heading above the level of the \
                     section it is in. A text item is a section of the report, headed by its \
                     label; headings inside it start at `###`",
                    self.group, self.line_no, self.name
                ));
            }
            item.body = body_lines.join("\n");
            return Ok(item);
        }

        let mut residual: Vec<String> = Vec::new();
        for line in &self.directives {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            if let Some(rest) = strip_directive_keyword(line, "label") {
                item.label = Some(parse_quoted_or_bare(rest));
                continue;
            }
            if let Some(rest) = strip_directive_keyword(line, "to") {
                item.style.destinations = Some(
                    Destination::parse_list(rest)
                        .map_err(|e| format!("{} '{}': {e}", self.kind.as_str(), self.name))?,
                );
                continue;
            }
            if let Some(rest) = strip_directive_keyword(line, "as") {
                let stem = rest.trim();
                // A stem is a file name, never a path (SRD-46).
                let plain = !stem.is_empty()
                    && !stem.starts_with('.')
                    && stem
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
                if !plain {
                    return Err(format!(
                        "{} '{}': `as {stem}` is not a file stem: letters, digits, `_`, `-` \
                         and `.`, not beginning with `.`",
                        self.kind.as_str(),
                        self.name
                    ));
                }
                item.as_stem = Some(stem.to_string());
                continue;
            }
            // `target <filename>` — per-item override that pins
            // the output markdown file independently of any
            // surrounding `file <filename>` scope. Used by the
            // persisted form (runner emits it for every item so
            // the round-trip through the db preserves the
            // target the workload's `file` scope assigned).
            if let Some(rest) = strip_directive_keyword(line, "target") {
                item.target_file = Some(rest.trim().to_string());
                continue;
            }
            // `order <n>` — declaration ordinal, emitted by the
            // persisted form so db-sourced renders keep the
            // workload's declaration order.
            if let Some(rest) = strip_directive_keyword(line, "order")
                && let Ok(n) = rest.trim().parse::<usize>()
            {
                item.order = Some(n);
                continue;
            }
            // `with-tables: [label1, label2, …]` — plot-only
            // multi-table fan-out. Emits one companion
            // table per distinct value tuple of the listed
            // labels. Comes before `with-table` matching so
            // the plural form isn't shadowed by the
            // prefix-trimmed singular.
            if let Some(rest) = strip_directive_keyword(line, "with-tables") {
                let trimmed = rest.trim().trim_matches(':').trim();
                let inner = trimmed.strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .ok_or_else(|| format!(
                        "report.{}:{} `with-tables`: expected `[label1, label2, …]`, got `{trimmed}`",
                        self.group, self.line_no,
                    ))?;
                let labels: Vec<String> = inner
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if labels.is_empty() {
                    return Err(format!(
                        "report.{}:{} `with-tables`: list is empty — drop the directive \
                         or list one or more label keys",
                        self.group, self.line_no,
                    ));
                }
                if !matches!(self.kind, Kind::Plot) {
                    warnings.push(format!(
                        "report.{}:{} item '{}' uses `with-tables` but is a {}; \
                         only plots can have a faceted companion table.",
                        self.group,
                        self.line_no,
                        item.name,
                        item.kind.as_str(),
                    ));
                } else {
                    item.with_tables = labels;
                }
                continue;
            }
            // `with-table: true|false` — plot-only flag
            // that asks the renderer to emit a companion
            // table immediately after the plot, sharing
            // the plot's underlying query data. SRD-46
            // §"Table-from-plot". Accepted-but-warned for
            // non-plot items.
            if let Some(rest) = strip_directive_keyword(line, "with-table") {
                let v = rest.trim().trim_matches(':').trim();
                item.with_table = crate::boolean::parse_bool("with-table", v)
                    .map_err(|e| format!("report.{}:{} {e}", self.group, self.line_no))?;
                if item.with_table && !matches!(self.kind, Kind::Plot) {
                    warnings.push(format!(
                        "report.{}:{} item '{}' uses `with-table` but is a {}; \
                         only plots can have a companion table.",
                        self.group,
                        self.line_no,
                        item.name,
                        item.kind.as_str(),
                    ));
                    item.with_table = false;
                }
                continue;
            }
            if let Some(rest) = strip_directive_keyword(line, "style") {
                let so = parse_series_override(rest).map_err(|e| {
                    format!("report.{}:{} `style`: {}", self.group, self.line_no, e,)
                })?;
                item.style.series.push(so);
                continue;
            }

            // What the line says about views (SRD-113): the views of
            // a `group_by:` or `series:` line and the whole of a
            // `split_by:` line are the item's; the labels stay in the
            // body, for the table or the plot to read.
            match item
                .style
                .views
                .take_item_line(self.kind, line)
                .map_err(|e| {
                    format!(
                        "report.{}:{}: {} '{}': {e}",
                        self.group,
                        self.line_no,
                        self.kind.as_str(),
                        self.name
                    )
                })? {
                Some(Some(kept)) => {
                    residual.push(kept);
                    continue;
                }
                Some(None) => continue,
                None => {}
            }

            if let Some(applied) = try_apply_style_directives(line, &mut item.style)? {
                if !applied {
                    residual.push(line.to_string());
                } else {
                    // Per-item directive that doesn't apply to the
                    // item's kind: warn (SRD-46 strict-mode hook).
                    if !style_directive_applies_to_kind(line, item.kind) {
                        warnings.push(format!(
                            "report.{}:{} item '{}' is a {} but uses \
                             directive `{}`, which has no effect on this kind",
                            self.group,
                            self.line_no,
                            item.name,
                            item.kind.as_str(),
                            line
                        ));
                    }
                }
                continue;
            }

            residual.push(line.to_string());
        }
        item.body = residual.join("\n");
        // A table's body is checked against the table grammar here,
        // when the workload loads, so that a column block missing its
        // query or a removed directive is reported with the report
        // group it is in, and not at the end of the run it was for.
        if matches!(self.kind, Kind::Table) {
            let keyed = keyed_above || !item.style.views.group_by.is_empty();
            let checked = if keyed {
                table_spec::TableSpec::parse_deferring_keys(&item.body)
            } else {
                table_spec::TableSpec::parse(&item.body)
            };
            if let Err(e) = checked {
                return Err(format!(
                    "report.{}:{}: table '{}': {e}",
                    self.group, self.line_no, item.name
                ));
            }
        }
        Ok(item)
    }
}

fn strip_directive_keyword<'a>(line: &'a str, kw: &str) -> Option<&'a str> {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix(kw) {
        let next = rest.chars().next();
        if next.is_none()
            || next == Some(' ')
            || next == Some('\t')
            || next == Some('=')
            || next == Some(':')
        {
            return Some(rest.trim_start_matches([' ', '\t', '=', ':']));
        }
    }
    None
}

fn strip_kind_keyword(line: &str) -> Option<(Kind, &str)> {
    for kw in ITEM_KIND_KEYWORDS {
        // The keyword is the whole first word: followed by a space,
        // or alone on its line. A bare `text` begins a block whose body
        // is the lines under it; a bare `plot`, `table` or `file` is
        // told to give a name. Either way the line starts an item, and
        // is never read as a line of the item before it (SRD-116 §14).
        if let Some(rest) = line.strip_prefix(kw)
            && rest.chars().next().is_none_or(char::is_whitespace)
        {
            let kind = match *kw {
                "plot" => Kind::Plot,
                "table" => Kind::Table,
                "stat" => Kind::Stat,
                "text" => Kind::Text,
                "file" => Kind::File,
                _ => unreachable!(),
            };
            return Some((kind, rest.trim_start()));
        }
    }
    None
}

/// `true` when `s` is a bare identifier-shaped token suitable to
/// use as the name of a `text <name>` block — `[A-Za-z_][A-Za-z0-9_-]*`.
/// Falls back to anonymous-text auto-naming when the first token
/// has whitespace, punctuation, or starts with a digit; that's
/// the legacy single-line `text <body>` shape.
fn is_bare_text_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_quoted_or_bare(s: &str) -> String {
    let s = s.trim();
    if let Some(stripped) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return stripped.to_string();
    }
    if let Some(stripped) = s.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
        return stripped.to_string();
    }
    s.to_string()
}

/// Apply style directives from a single line (any combination
/// of `key=value` pairs separated by whitespace or commas) to
/// the given Style. Returns `Ok(Some(true))` if every token on
/// the line was a recognized style directive, `Ok(Some(false))`
/// if some tokens belonged to the kind-specific spec body, or
/// `Ok(None)` if the line doesn't look like a style directive
/// line at all (no `=` and no leading style keyword).
fn try_apply_style_directives(line: &str, style: &mut Style) -> Result<Option<bool>, String> {
    if !line.contains('=') && !line_starts_with_any(line, STYLE_DIRECTIVE_KEYWORDS) {
        return Ok(None);
    }
    let mut all_consumed = true;
    for (position, token) in tokenize_directive_line(line).into_iter().enumerate() {
        if let Some((k, v)) = token.split_once('=') {
            if STYLE_DIRECTIVE_KEYWORDS.contains(&k) {
                apply_one_style_kv(k, v, style)?;
            } else {
                all_consumed = false;
            }
        } else if position == 0 && STYLE_DIRECTIVE_KEYWORDS.contains(&token.as_str()) {
            // A line that OPENS with a bare style keyword is a style
            // directive missing its value. The same word later on a
            // line is the body's own: a label named `size` in
            // `group_by: ds, size` or `by (ds, size)` is not a
            // directive.
            return Err(format!("style directive `{token}` requires a value"));
        } else {
            all_consumed = false;
        }
    }
    Ok(Some(all_consumed))
}

fn apply_one_style_kv(k: &str, v: &str, style: &mut Style) -> Result<(), String> {
    let v = v.trim().trim_matches('"').trim_matches('\'');
    match k {
        "palette" => style.palette = Some(v.to_string()),
        "line" => style.line = Some(v.to_string()),
        "width" => {
            style.width = Some(
                v.parse()
                    .map_err(|_| format!("`width={v}` is not a number"))?,
            )
        }
        "marker" => style.marker = Some(v.to_string()),
        "size" => {
            style.size = Some(
                v.parse()
                    .map_err(|_| format!("`size={v}` is not a number"))?,
            )
        }
        "color" => style.color = Some(v.to_string()),
        "figure_width" => {
            style.figure_width = Some(
                v.parse()
                    .map_err(|_| format!("`figure_width={v}` is not an integer"))?,
            )
        }
        "figure_height" => {
            style.figure_height = Some(
                v.parse()
                    .map_err(|_| format!("`figure_height={v}` is not an integer"))?,
            )
        }
        // Routing, not cosmetics — but it cascades through the
        // same `defaults:` mapping, so it is applied here.
        "to" => style.destinations = Some(Destination::parse_list(v)?),
        _ => return Err(format!("unknown style directive `{k}`")),
    }
    Ok(())
}

fn tokenize_directive_line(line: &str) -> Vec<String> {
    // Split on whitespace and commas at depth 0. Quoted values
    // stay together. No JSON braces here — those are only inside
    // `series` sub-blocks and parsed separately.
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
                cur.push(ch);
            }
            Some(_) => cur.push(ch),
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                ' ' | '\t' | ',' => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            },
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn line_starts_with_any(line: &str, kws: &[&str]) -> bool {
    let trimmed = line.trim_start();
    kws.iter().any(|kw| {
        trimmed.starts_with(kw)
            && trimmed
                .as_bytes()
                .get(kw.len())
                .is_none_or(|c| matches!(*c, b' ' | b'\t' | b'='))
    })
}

fn style_directive_applies_to_kind(line: &str, kind: Kind) -> bool {
    let head = tokenize_directive_line(line)
        .first()
        .map(|s| {
            s.split_once('=')
                .map(|(k, _)| k.to_string())
                .unwrap_or_else(|| s.clone())
        })
        .unwrap_or_default();
    !matches!(
        (kind, head.as_str()),
        (Kind::Table, "line" | "width" | "marker" | "size")
    )
}

fn parse_series_override(s: &str) -> Result<SeriesOverride, String> {
    // Shape: `<key>=<value> {<json>}`, `<key>=<value> <directives>`,
    // or the colon-separator form `<key>=<value>:<directives>` (same
    // shape the plot DSL's --style flag accepts; lets workload
    // authors write `style phase=pvs_query:line=dotted` without
    // having to remember which directive uses which separator).
    let s = s.trim();
    // Try `:` first when it appears before any whitespace — that's
    // the colon-form. Otherwise the head ends at the first
    // whitespace boundary as before.
    let first_colon = s.find(':');
    let first_ws = s.find(char::is_whitespace);
    let split_at = match (first_colon, first_ws) {
        (Some(c), Some(w)) if c < w => Some((c, 1)), // colon wins
        (Some(c), None) => Some((c, 1)),
        (_, Some(w)) => Some((w, 1)),
        (None, None) => None,
    };
    let (head, rest) = match split_at {
        Some((idx, n)) => (&s[..idx], s[idx + n..].trim_start()),
        None => (s, ""),
    };
    let (key, value) = head
        .split_once('=')
        .ok_or_else(|| format!("series discriminator must be <key>=<value>, got `{head}`"))?;

    let mut style = Style::default();
    let rest = rest.trim();

    if rest.starts_with('{') {
        // JSON sub-block — strict.
        if !rest.ends_with('}') {
            return Err("JSON sub-block must close with `}` on the same line".to_string());
        }
        let json: serde_json::Value =
            serde_json::from_str(rest).map_err(|e| format!("JSON sub-block parse error: {e}"))?;
        apply_json_to_style(&json, &mut style)?;
    } else if !rest.is_empty() {
        // Brace-free directive form.
        try_apply_style_directives(rest, &mut style)?;
    }

    Ok(SeriesOverride {
        key: key.trim().to_string(),
        value: value
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_string(),
        style,
    })
}

fn apply_json_to_style(v: &serde_json::Value, style: &mut Style) -> Result<(), String> {
    let map = v
        .as_object()
        .ok_or_else(|| "series JSON sub-block must be an object".to_string())?;
    for (k, val) in map {
        let v_str = match val {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            _ => {
                return Err(format!(
                    "series JSON sub-block: value for `{k}` must be a string, number, or bool"
                ));
            }
        };
        apply_one_style_kv(k, &v_str, style)?;
    }
    Ok(())
}

/// Apply a group's `defaults` line: `key=value` directives, each a
/// style directive, the routing (`to=`), or a view directive
/// (`group_by=`, `series=`, `split_by=`; SRD-113).
///
/// A value that is a list (`to=stdout, sessiondir`,
/// `split_by=@cell, profile`) goes on after its commas. Everything on
/// the line is a directive the line takes: a word that is not is an
/// error, since a default that is dropped changes every item of the
/// group without a sign.
fn apply_defaults_line(line: &str, style: &mut Style) -> Result<(), String> {
    // Each directive with the values that follow it.
    let mut given: Vec<(String, Vec<String>)> = Vec::new();
    for token in tokenize_directive_line(line) {
        match token.split_once('=') {
            Some((key, value)) => given.push((key.to_string(), vec![value.to_string()])),
            None => match given.last_mut() {
                Some((key, values)) if key == "to" || views::KEYS.contains(&key.as_str()) => {
                    values.push(token)
                }
                _ => {
                    return Err(format!(
                        "`{token}` in a `defaults` line is not a directive: each is written                          `key=value`"
                    ));
                }
            },
        }
    }
    for (key, values) in given {
        if views::KEYS.contains(&key.as_str()) {
            style.views.take_default(&key, &values.join(", "))?;
        } else if key == "to" {
            apply_one_style_kv("to", &values.join(", "), style)?;
        } else {
            apply_one_style_kv(&key, &values[0], style)
                .map_err(|e| format!("{e} (in a `defaults` line)"))?;
        }
    }
    Ok(())
}

/// Strip a `#` line comment from one source line. A `#` starts
/// a comment only when it is at line start or preceded by
/// whitespace — so hex colors (`#117733`) and JSON sub-blocks
/// (`{"color": "#fff"}`) are unaffected. Quoted strings are
/// honoured so `label "see #1 above"` keeps its `#`.
fn strip_line_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_ws = true; // start-of-line counts as whitespace boundary
    for (i, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
                prev_ws = false;
            }
            Some(_) => {
                prev_ws = false;
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    prev_ws = false;
                }
                '#' if prev_ws => return &line[..i],
                c if c.is_whitespace() => {
                    prev_ws = true;
                }
                _ => {
                    prev_ws = false;
                }
            },
        }
    }
    line
}

fn parse_style_mapping(v: &serde_json::Value) -> Result<Style, String> {
    let map = v
        .as_object()
        .ok_or_else(|| "must be a mapping of style directives".to_string())?;
    let mut style = Style::default();
    for (key, val) in map {
        let key = key.as_str();
        let value: String = match val {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Null => continue,
            _ => {
                return Err(format!(
                    "value for `{key}` must be a scalar (string, number, or bool)"
                ));
            }
        };
        if views::KEYS.contains(&key) {
            style.views.take_default(key, &value)?;
        } else {
            apply_one_style_kv(key, &value, &mut style)?;
        }
    }
    Ok(style)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(yaml: &str) -> ParsedReport {
        let v: serde_json::Value = serde_yaml::from_str(yaml).unwrap();
        parse_report(&v).unwrap()
    }

    #[test]
    fn single_plot_minimal() {
        let p = parse(
            r#"
recall_block: |
  plot recall_at_k10
    over limit by profile
    label "Recall@10 vs k limit"
"#,
        );
        assert_eq!(p.report.groups.len(), 1);
        let g = &p.report.groups[0];
        assert_eq!(g.name, "recall_block");
        assert_eq!(g.items.len(), 1);
        let item = &g.items[0];
        assert_eq!(item.kind, Kind::Plot);
        assert_eq!(item.name, "recall_at_k10");
        assert_eq!(item.label.as_deref(), Some("Recall@10 vs k limit"));
        assert!(item.body.contains("over limit"));
    }

    #[test]
    fn defaults_at_root_and_group() {
        let p = parse(
            r#"
defaults:
  palette: wong
  width: 1024

recall_block: |
  defaults palette=tol_muted
  plot recall_at_k10 over limit
"#,
        );
        assert_eq!(p.report.defaults.palette.as_deref(), Some("wong"));
        assert_eq!(p.report.defaults.width, Some(1024.0));
        let g = &p.report.groups[0];
        assert_eq!(g.defaults.palette.as_deref(), Some("tol_muted"));
        // Item-level inherits via merge_from at apply time.
        let s = p.report.effective_style(g, &g.items[0]);
        assert_eq!(s.palette.as_deref(), Some("tol_muted"));
        assert_eq!(s.width, Some(1024.0));
    }

    #[test]
    fn plots_and_tables_in_one_group() {
        let p = parse(
            r#"
combo: |
  plot recall_at_k10 over limit
  table recall_summary metric=recall@.* group_by=profile
"#,
        );
        let items = &p.report.groups[0].items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, Kind::Plot);
        assert_eq!(items[0].name, "recall_at_k10");
        assert_eq!(items[1].kind, Kind::Table);
        assert_eq!(items[1].name, "recall_summary");
    }

    #[test]
    fn style_json_sub_block() {
        let p = parse(
            r#"
g: |
  plot p1 over x
    style profile=hnsw {"line": "dashed", "marker": "triangle"}
"#,
        );
        let item = &p.report.groups[0].items[0];
        assert_eq!(item.style.series.len(), 1);
        let so = &item.style.series[0];
        assert_eq!(so.key, "profile");
        assert_eq!(so.value, "hnsw");
        assert_eq!(so.style.line.as_deref(), Some("dashed"));
        assert_eq!(so.style.marker.as_deref(), Some("triangle"));
    }

    #[test]
    fn style_directive_form() {
        let p = parse(
            r#"
g: |
  plot p1 over x
    style profile=ivf line=dotted color=#117733
"#,
        );
        let so = &p.report.groups[0].items[0].style.series[0];
        assert_eq!(so.value, "ivf");
        assert_eq!(so.style.line.as_deref(), Some("dotted"));
        assert_eq!(so.style.color.as_deref(), Some("#117733"));
    }

    #[test]
    fn duplicate_name_is_error() {
        let v: serde_json::Value = serde_yaml::from_str(
            r#"
g1: "plot dup over x"
g2: "plot dup over y"
"#,
        )
        .unwrap();
        assert!(parse_report(&v).is_err());
    }

    #[test]
    fn empty_group_warns() {
        let p = parse(
            r#"
empty_block: ""
"#,
        );
        assert_eq!(p.report.groups.len(), 1);
        assert!(p.warnings.iter().any(|w| w.contains("empty_block")));
    }

    #[test]
    fn persisted_text_item_round_trips_name_target_and_order() {
        // The full text-identity round trip: named text with a
        // heading label, a file target, and a declaration
        // ordinal must come back from the persisted form with
        // NOTHING leaked into the prose body. (Before this, the
        // header lost its named signal — the name and `target`
        // line rendered as prose and the section fell back to
        // summary.md.)
        let item = ReportItem {
            kind: Kind::Text,
            name: "key_metrics_overview".to_string(),
            label: Some("Overview".to_string()),
            target_file: Some("key_metrics.md".to_string()),
            order: Some(3),
            body: "First prose line.\ntarget audience is prose, not a directive.".to_string(),
            ..Default::default()
        };
        let persisted = item.to_yaml_directive_string();
        let back = parse_persisted_item(&persisted).expect("round-trip parse");
        assert_eq!(back.kind, Kind::Text);
        assert_eq!(back.name, "key_metrics_overview");
        assert_eq!(back.label.as_deref(), Some("Overview"));
        assert_eq!(back.target_file.as_deref(), Some("key_metrics.md"));
        assert_eq!(back.order, Some(3));
        // Prose survives verbatim — including a line that merely
        // STARTS with the word `target` (multi-token ⇒ prose).
        assert_eq!(back.body, item.body);
    }

    #[test]
    fn destination_list_parses_spellings_and_rejects_junk() {
        use Destination::*;
        assert_eq!(Destination::parse_list("stdout").unwrap(), vec![Stdout]);
        // Comma, whitespace, and mixed separators all work.
        assert_eq!(
            Destination::parse_list("stdout, sessiondir").unwrap(),
            vec![Stdout, SessionDir]
        );
        assert_eq!(
            Destination::parse_list("sessiondir stderr").unwrap(),
            vec![SessionDir, Stderr]
        );
        // Retired spellings and case variants are errors naming the
        // canonical word.
        for (retired, canonical) in [
            ("session", "sessiondir"),
            ("session_dir", "sessiondir"),
            ("off", "none"),
        ] {
            let err = Destination::parse_list(retired).unwrap_err();
            assert!(err.contains(&format!("write '{canonical}'")), "{err}");
        }
        assert!(Destination::parse_list("STDOUT").is_err());
        // Duplicates collapse rather than double-delivering.
        assert_eq!(
            Destination::parse_list("stdout,stdout").unwrap(),
            vec![Stdout]
        );
        // `none` is a suppression, not a peer: alone it suppresses;
        // beside a real destination it is an error, not a silent win.
        assert_eq!(Destination::parse_list("none").unwrap(), vec![None]);
        assert!(Destination::parse_list("stdout, none, sessiondir").is_err());
        // An unknown destination names the vocabulary.
        let err = Destination::parse_list("syslog").unwrap_err();
        assert!(err.contains("syslog"), "{err}");
        assert!(err.contains("sessiondir"), "names the vocabulary: {err}");
        // An empty list is an error, not a silent no-op.
        assert!(Destination::parse_list("  ").is_err());
    }

    #[test]
    fn to_directive_parses_and_cascades_replacing_outer() {
        let yaml: serde_json::Value = serde_yaml::from_str(
            r#"
defaults:
  to: sessiondir
routed: |
  table alpha:
    to stdout
    query: v: avg(x)
  table beta:
    query: v: avg(y)
"#,
        )
        .expect("yaml");
        let parsed = parse_report(&yaml).expect("parse report");
        let group = &parsed.report.groups[0];
        let alpha = parsed.report.find("alpha").expect("alpha");
        let beta = parsed.report.find("beta").expect("beta");

        // The item declaration REPLACES the report default rather
        // than unioning with it — `to stdout` means stdout, not
        // "stdout on top of sessiondir".
        assert_eq!(
            parsed.report.effective_style(group, alpha).destinations,
            Some(vec![Destination::Stdout])
        );
        // An item that declared nothing inherits the cascade.
        assert_eq!(
            parsed.report.effective_style(group, beta).destinations,
            Some(vec![Destination::SessionDir])
        );
    }

    #[test]
    fn undeclared_routing_stays_none_so_the_caller_supplies_the_default() {
        // Nothing anywhere in the cascade declared `to`, so the
        // parsed style carries `None` — the render entry point
        // decides, and the two entry points differ (files-only for
        // the automatic run-end render, files+stdout for an
        // explicit `nmbrs report`).
        let yaml: serde_json::Value = serde_yaml::from_str(
            r#"
plain: |
  table alpha:
    query: v: avg(x)
"#,
        )
        .expect("yaml");
        let parsed = parse_report(&yaml).expect("parse report");
        let group = &parsed.report.groups[0];
        let alpha = parsed.report.find("alpha").expect("alpha");
        assert_eq!(
            parsed.report.effective_style(group, alpha).destinations,
            Option::None
        );
        assert_eq!(
            parsed
                .report
                .effective_style(group, alpha)
                .destinations_or(&[Destination::SessionDir]),
            vec![Destination::SessionDir]
        );
    }

    #[test]
    fn routing_round_trips_through_the_persisted_form() {
        // `to` must survive the db round-trip, or an item replayed
        // by `nmbrs report` would land where the replaying command
        // defaults instead of where it was declared.
        let yaml: serde_json::Value = serde_yaml::from_str(
            r#"
routed: |
  table alpha:
    to stdout, sessiondir
    query: v: avg(x)
"#,
        )
        .expect("yaml");
        let parsed = parse_report(&yaml).expect("parse report");
        let item = parsed.report.find("alpha").expect("alpha");
        let persisted = item.to_yaml_directive_string();
        assert!(
            persisted.contains("to stdout, sessiondir"),
            "persisted form carries routing: {persisted}"
        );
        let back = parse_persisted_item(&persisted).expect("round-trip");
        assert_eq!(
            back.style.destinations,
            Some(vec![Destination::Stdout, Destination::SessionDir])
        );
    }

    #[test]
    fn parse_report_stamps_declaration_ordinals() {
        let yaml: serde_json::Value = serde_yaml::from_str(
            r#"
section_a: |
  table alpha:
    query: v: avg(x)
  text zeta label "Z":
   prose
section_b: |
  table beta:
    query: v: avg(y)
"#,
        )
        .expect("yaml");
        let parsed = parse_report(&yaml).expect("parse report");
        let orders: Vec<(String, Option<usize>)> = parsed
            .report
            .items()
            .map(|i| (i.name.clone(), i.order))
            .collect();
        assert_eq!(
            orders,
            vec![
                ("alpha".to_string(), Some(0)),
                ("zeta".to_string(), Some(1)),
                ("beta".to_string(), Some(2)),
            ]
        );
    }

    #[test]
    fn parse_persisted_item_strips_with_table_from_body() {
        // Verbatim shape produced by `to_yaml_directive_string`
        // and written to `session_metadata.report.<name>`.
        // Lines start at column 0 (no indentation in the
        // persisted form). The plot must survive a round-trip
        // with `with_table=true` and no `with-table` line in
        // the body.
        let body = "plot recall_1_mean
label \"ALL 1-recall@R, oracles & PVS\"
target oracles_report.md
legend: bottom-right
x: r
y1: avg(recall_mean{k=\"1\"}) by (k,r)
y-ranges: [[0.0,1.0]]
with-table: true";
        let item = parse_persisted_item(body).expect("parse_persisted_item should succeed");
        assert_eq!(item.name, "recall_1_mean");
        assert!(item.with_table, "with_table should be set");
        assert!(
            !item.body.contains("with-table"),
            "body should not contain with-table line; got: {:?}",
            item.body,
        );
    }

    #[test]
    fn with_table_colon_form_consumed_not_in_body() {
        // Regression: the YAML colon form `with-table: true` used
        // to fall through `strip_directive_keyword` (which only
        // accepted space/tab/`=` separators), leaving the line in
        // `item.body`. The plot renderer then saw it as an
        // unknown directive and failed every plot it touched.
        let p = parse(
            r#"
g: |
  plot p1
    over limit
    with-table: true
"#,
        );
        let item = &p.report.groups[0].items[0];
        assert!(item.with_table, "with-table flag should be set");
        assert!(
            !item.body.contains("with-table"),
            "with-table line should be stripped from body, got: {:?}",
            item.body,
        );
    }

    #[test]
    fn unknown_directive_falls_into_body() {
        let p = parse(
            r#"
g: |
  plot p1
    over limit
    where dataset=example
    custom_directive=foo
"#,
        );
        let item = &p.report.groups[0].items[0];
        assert!(item.body.contains("over limit"));
        assert!(item.body.contains("custom_directive=foo"));
    }

    #[test]
    fn label_with_quotes() {
        let p = parse(
            r#"
g: |
  plot p1 over x
    label 'p99 latency'
"#,
        );
        assert_eq!(
            p.report.groups[0].items[0].label.as_deref(),
            Some("p99 latency")
        );
    }

    #[test]
    fn item_name_collides_with_directive_keyword_errors() {
        let v: serde_json::Value = serde_yaml::from_str(
            r#"
g: "plot palette over x"
"#,
        )
        .unwrap();
        assert!(parse_report(&v).is_err());
    }

    #[test]
    fn declaration_order_preserved_across_groups() {
        let p = parse(
            r#"
zzz_block: "plot z over x"
aaa_block: "plot a over x"
mmm_block: "plot m over x"
"#,
        );
        let names: Vec<_> = p.report.groups.iter().map(|g| g.name.clone()).collect();
        assert_eq!(names, vec!["zzz_block", "aaa_block", "mmm_block"]);
    }

    #[test]
    fn style_cascade_root_to_item() {
        let p = parse(
            r#"
defaults:
  palette: wong
  width: 1024

g: |
  defaults palette=tol_muted
  plot p1 over x
    palette=ibm
"#,
        );
        let g = &p.report.groups[0];
        let item = &g.items[0];
        let s = p.report.effective_style(g, item);
        assert_eq!(s.palette.as_deref(), Some("ibm"));
        assert_eq!(s.width, Some(1024.0));
    }

    #[test]
    fn text_kind_keeps_body_verbatim() {
        let p = parse(
            r#"
intro: |
  text Welcome to the report.
   Multi-line prose continues here
   with arbitrary text.
"#,
        );
        let item = &p.report.groups[0].items[0];
        assert_eq!(item.kind, Kind::Text);
        assert_eq!(item.name, "text_001");
        assert!(item.body.contains("Welcome to the report"));
        assert!(item.body.contains("arbitrary text"));
    }

    #[test]
    fn file_directive_scopes_following_items() {
        let p = parse(
            r#"
sections: |
  file my_report.md label 'Markdown Report'
    text Intro paragraph
    plot recall_at_k10 over limit
    table summary metric=recall@.* group_by=p
"#,
        );
        let items = &p.report.groups[0].items;
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].kind, Kind::File);
        assert_eq!(items[0].name, "my_report.md");
        assert_eq!(items[0].label.as_deref(), Some("Markdown Report"));
        // Subsequent items inherit the file as target.
        for it in &items[1..] {
            assert_eq!(
                it.target_file.as_deref(),
                Some("my_report.md"),
                "item {} should target my_report.md, got {:?}",
                it.name,
                it.target_file
            );
        }
    }

    #[test]
    fn file_switch_resets_scope() {
        let p = parse(
            r#"
two_files: |
  file alpha.md label 'Alpha'
    plot p1 over x
  file beta.md
    plot p2 over y
"#,
        );
        let items = &p.report.groups[0].items;
        // Items 0=file alpha, 1=plot p1 (alpha), 2=file beta, 3=plot p2 (beta)
        assert_eq!(items[0].name, "alpha.md");
        assert_eq!(items[1].target_file.as_deref(), Some("alpha.md"));
        assert_eq!(items[2].name, "beta.md");
        assert_eq!(items[3].target_file.as_deref(), Some("beta.md"));
    }

    #[test]
    fn items_before_any_file_have_no_target() {
        let p = parse(
            r#"
mixed: |
  plot orphan over x
  file r.md
    plot inside over x
"#,
        );
        let items = &p.report.groups[0].items;
        assert_eq!(items[0].name, "orphan");
        assert_eq!(items[0].target_file, None);
        assert_eq!(items[2].name, "inside");
        assert_eq!(items[2].target_file.as_deref(), Some("r.md"));
    }

    #[test]
    fn hash_line_comments_stripped() {
        let p = parse(
            r#"
g: |
  # comment line — ignored
  plot p1   # trailing comment
    over limit  # also stripped
    label "Mean recall"  # don't strip inside quotes
"#,
        );
        let item = &p.report.groups[0].items[0];
        assert_eq!(item.kind, Kind::Plot);
        assert_eq!(item.name, "p1");
        assert!(
            item.body.contains("over limit"),
            "body kept: {:?}",
            item.body
        );
        assert!(
            !item.body.contains("trailing"),
            "comment leaked: {:?}",
            item.body
        );
        assert_eq!(item.label.as_deref(), Some("Mean recall"));
    }

    #[test]
    fn auto_text_names_unique_across_document() {
        let p = parse(
            r#"
g1: |
  text First
  text Second
g2: |
  text Third
"#,
        );
        let g1 = &p.report.groups[0];
        assert_eq!(g1.items[0].name, "text_001");
        assert_eq!(g1.items[1].name, "text_002");
        // Counter is global, not per-group, so persistence keys
        // (`report.<name>`) stay unique.
        let g2 = &p.report.groups[1];
        assert_eq!(g2.items[0].name, "text_003");
    }

    #[test]
    fn label_directive_strips_quotes() {
        let p = parse(
            r#"
g: |
  plot p1 over x
    label "My label"
  plot p2 over x
    label 'Another'
"#,
        );
        let items = &p.report.groups[0].items;
        assert_eq!(items[0].label.as_deref(), Some("My label"));
        assert_eq!(items[1].label.as_deref(), Some("Another"));
    }

    // ------------------------------------------------------------------
    // Round-trip emitter — Phase A SRD-64 contract test
    // ------------------------------------------------------------------
    //
    // For every report-grammar shape we accept, the emitter
    // must produce a string that re-parses to an equal AST.
    // That's the contract that lets `--add` write the same
    // grammar back to YAML faithfully.

    fn round_trip_via_group(item: &ReportItem) -> ReportItem {
        let group_body = item.to_yaml_directive_string();
        let yaml = format!(
            "g: |\n{}",
            group_body
                .lines()
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let parsed = parse(&yaml);
        assert_eq!(
            parsed.report.groups.len(),
            1,
            "round-trip should yield one group, got: {parsed:#?}"
        );
        let items = &parsed.report.groups[0].items;
        assert_eq!(
            items.len(),
            1,
            "round-trip should yield one item, got: {items:#?}"
        );
        items[0].clone()
    }

    fn assert_round_trip_eq(item: ReportItem) {
        let recovered = round_trip_via_group(&item);
        // Compare individual fields for clearer diffs on failure.
        assert_eq!(recovered.kind, item.kind);
        assert_eq!(recovered.name, item.name);
        assert_eq!(recovered.label, item.label);
        assert_eq!(recovered.as_stem, item.as_stem);
        assert_eq!(recovered.style.palette, item.style.palette);
        assert_eq!(recovered.style.line, item.style.line);
        assert_eq!(recovered.style.width, item.style.width);
        assert_eq!(recovered.style.marker, item.style.marker);
        assert_eq!(recovered.style.size, item.style.size);
        assert_eq!(recovered.style.color, item.style.color);
        assert_eq!(recovered.style.figure_width, item.style.figure_width);
        assert_eq!(recovered.style.figure_height, item.style.figure_height);
        assert_eq!(recovered.style.series.len(), item.style.series.len());
        for (a, b) in recovered.style.series.iter().zip(&item.style.series) {
            assert_eq!(a.key, b.key);
            assert_eq!(a.value, b.value);
        }
        // Body comparison is whitespace-tolerant: the emitter
        // re-indents to canonical 2-space, the parser strips
        // leading whitespace anyway.
        let normalize = |s: &str| {
            s.split('\n')
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(normalize(&recovered.body), normalize(&item.body));
    }

    #[test]
    fn round_trip_minimal_plot() {
        let item = ReportItem {
            kind: Kind::Plot,
            name: "demo".to_string(),
            body: "over cycle\nmetric=throughput".to_string(),
            ..Default::default()
        };
        assert_round_trip_eq(item);
    }

    #[test]
    fn round_trip_plot_with_label_and_palette() {
        let mut item = ReportItem {
            kind: Kind::Plot,
            name: "recall".to_string(),
            label: Some("Recall@10".to_string()),
            body: "over limit\nby profile".to_string(),
            ..Default::default()
        };
        item.style.palette = Some("wong".to_string());
        assert_round_trip_eq(item);
    }

    #[test]
    fn round_trip_plot_full_style() {
        let mut item = ReportItem {
            kind: Kind::Plot,
            name: "full".to_string(),
            label: Some("Full".to_string()),
            as_stem: Some("plot_full".to_string()),
            body: "over limit\nby profile\nwhere dataset=example\nagg=mean".to_string(),
            ..Default::default()
        };
        item.style.palette = Some("tol_muted".to_string());
        item.style.line = Some("dashed".to_string());
        item.style.width = Some(2.0);
        item.style.marker = Some("circle".to_string());
        item.style.size = Some(4.0);
        item.style.color = Some("#117733".to_string());
        item.style.figure_width = Some(800);
        item.style.figure_height = Some(600);
        assert_round_trip_eq(item);
    }

    #[test]
    fn round_trip_table() {
        let mut item = ReportItem {
            kind: Kind::Table,
            name: "summary".to_string(),
            label: Some("Summary".to_string()),
            body: "metric=recall@.*\ngroup_by=profile".to_string(),
            ..Default::default()
        };
        item.style.palette = Some("wong".to_string());
        assert_round_trip_eq(item);
    }

    #[test]
    fn round_trip_with_series_overrides() {
        let mut item = ReportItem {
            kind: Kind::Plot,
            name: "perseries".to_string(),
            body: "over limit\nby profile".to_string(),
            ..Default::default()
        };
        let s1 = Style {
            line: Some("dashed".to_string()),
            marker: Some("triangle".to_string()),
            ..Default::default()
        };
        item.style.series.push(SeriesOverride {
            key: "profile".to_string(),
            value: "hnsw".to_string(),
            style: s1,
        });
        let s2 = Style {
            line: Some("solid".to_string()),
            ..Default::default()
        };
        item.style.series.push(SeriesOverride {
            key: "profile".to_string(),
            value: "ivf".to_string(),
            style: s2,
        });
        let recovered = round_trip_via_group(&item);
        assert_eq!(recovered.style.series.len(), 2);
        assert_eq!(recovered.style.series[0].key, "profile");
        assert_eq!(recovered.style.series[0].value, "hnsw");
        assert_eq!(
            recovered.style.series[0].style.line.as_deref(),
            Some("dashed")
        );
        assert_eq!(
            recovered.style.series[0].style.marker.as_deref(),
            Some("triangle")
        );
        assert_eq!(recovered.style.series[1].value, "ivf");
        assert_eq!(
            recovered.style.series[1].style.line.as_deref(),
            Some("solid")
        );
    }

    /// A label is what lies between its outer quotes, so one that
    /// holds a quote or a backslash is stored as it is and reads back
    /// as it was written (SRD-46 "Persistence").
    #[test]
    fn a_label_that_holds_quotes_reads_back_as_written() {
        for label in [
            r#"He said "hi""#,
            r#"Peak ([[ max(depth{phase="probe"}) ]] deep)"#,
            r#"a regex: {lane=~"a\d+"}"#,
            r#""quoted from end to end""#,
        ] {
            for kind in [Kind::Plot, Kind::Table] {
                let item = ReportItem {
                    kind,
                    name: "tricky".to_string(),
                    label: Some(label.to_string()),
                    body: "y1: max(depth)".to_string(),
                    ..Default::default()
                };
                let stored = item.to_yaml_directive_string();
                let back =
                    parse_persisted_item(&stored).unwrap_or_else(|e| panic!("{e}\n{stored}"));
                assert_eq!(back.label.as_deref(), Some(label), "{stored}");
            }
        }
    }

    #[test]
    fn emitter_orders_directives_canonically() {
        // `as` comes before `label`; identity before style;
        // style (scalar fields) before body; body before
        // per-series style overrides. This is the canonical
        // order from vocab::ALL_DIRECTIVES so the round-trip
        // stays stable.
        let mut item = ReportItem {
            kind: Kind::Plot,
            name: "ordered".to_string(),
            label: Some("L".to_string()),
            as_stem: Some("S".to_string()),
            body: "over cycle".to_string(),
            ..Default::default()
        };
        item.style.palette = Some("wong".to_string());
        item.style.series.push(SeriesOverride {
            key: "k".to_string(),
            value: "v".to_string(),
            style: Style::default(),
        });
        let s = item.to_yaml_directive_string();
        let pos = |needle: &str| {
            s.find(needle)
                .unwrap_or_else(|| panic!("missing {needle} in:\n{s}"))
        };
        let pos_as = pos("as S");
        let pos_label = pos("label \"L\"");
        let pos_style = pos("palette=wong");
        let pos_body = pos("over cycle");
        let pos_per_series = pos("style k=v");
        assert!(pos_as < pos_label, "as before label");
        assert!(pos_label < pos_style, "label before style");
        assert!(pos_style < pos_body, "style before body");
        assert!(
            pos_body < pos_per_series,
            "body before per-series style overrides"
        );
    }
}
