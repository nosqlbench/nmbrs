// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The `document:` key of a `report:` block: what the rendered files
//! are titled and what nmbrs adds around the author's content
//! (SRD-116 §1).

use serde::{Deserialize, Serialize};

/// The key a session stores its report's document under.
pub const STORED_KEY: &str = "report_document";

/// What nmbrs adds around the author's content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frame {
    /// The title, then Run Details, then the content.
    #[default]
    Session,
    /// The title, the content, and Run Details as the last section.
    Minimal,
    /// The title and the content. Nothing nmbrs wrote.
    None,
}

/// How a section heading is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Headings {
    /// `## 3. Latency P99 (plot)`: figure number, label, item kind.
    #[default]
    Numbered,
    /// `## Latency P99`: the label alone.
    Plain,
}

/// The document a report renders into.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Document {
    /// The first-level heading of every file the report writes.
    /// `None` is `nmbrs session report`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// One line under the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    /// What nmbrs adds around the content.
    #[serde(default)]
    pub frame: Frame,
    /// How section headings are written.
    #[serde(default)]
    pub headings: Headings,
}

/// The title of a document that declares none.
pub const DEFAULT_TITLE: &str = "nmbrs session report";

impl Document {
    /// Parse the `document:` mapping. A key outside the four is an
    /// error that lists them, as is a value outside a key's set.
    pub fn parse(value: &serde_json::Value) -> Result<Self, String> {
        let map = value
            .as_object()
            .ok_or_else(|| "must be a mapping of title, subtitle, frame, headings".to_string())?;
        let mut doc = Document::default();
        for (key, v) in map {
            let text = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => return Err(format!("`{key}` must be text")),
            };
            match key.as_str() {
                "title" => doc.title = Some(text),
                "subtitle" => doc.subtitle = Some(text),
                "frame" => {
                    doc.frame = match text.as_str() {
                        "session" => Frame::Session,
                        "minimal" => Frame::Minimal,
                        "none" => Frame::None,
                        other => {
                            return Err(format!(
                                "`frame: {other}` is not a frame; it is one of session, minimal, none"
                            ));
                        }
                    }
                }
                "headings" => {
                    doc.headings = match text.as_str() {
                        "numbered" => Headings::Numbered,
                        "plain" => Headings::Plain,
                        other => {
                            return Err(format!(
                                "`headings: {other}` is not a heading style; it is numbered or plain"
                            ));
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "`{other}` is not a key of `document`; the keys are title, subtitle, \
                         frame, headings"
                    ));
                }
            }
        }
        Ok(doc)
    }

    /// A child's document over this one: each key the child set wins.
    pub fn merge_from(&mut self, child: &Document) {
        if child.title.is_some() {
            self.title = child.title.clone();
        }
        if child.subtitle.is_some() {
            self.subtitle = child.subtitle.clone();
        }
        if child.frame != Frame::default() {
            self.frame = child.frame;
        }
        if child.headings != Headings::default() {
            self.headings = child.headings;
        }
    }

    /// Whether this is the document of a report that declared none.
    pub fn is_default(&self) -> bool {
        *self == Document::default()
    }

    /// The heading of one item's section.
    ///
    /// `kind` is the item kind's word (`table`, `plot`, `text`) and
    /// `figure` its figure number when it has one.
    pub fn section_heading(&self, label: &str, kind: &str, figure: Option<usize>) -> String {
        match (self.headings, figure) {
            (Headings::Plain, _) => label.to_string(),
            (Headings::Numbered, Some(n)) => format!("{n}. {label} ({kind})"),
            (Headings::Numbered, None) => format!("{label} ({kind})"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_keys_parse_and_others_are_named() {
        let doc = Document::parse(&serde_json::json!({
            "title": "Vector search performance",
            "subtitle": "{dataset}, {profile}",
            "frame": "minimal",
            "headings": "plain",
        }))
        .unwrap();
        assert_eq!(doc.title.as_deref(), Some("Vector search performance"));
        assert_eq!(doc.frame, Frame::Minimal);
        assert_eq!(doc.headings, Headings::Plain);

        let err = Document::parse(&serde_json::json!({"titel": "x"})).unwrap_err();
        assert!(err.contains("title, subtitle, frame, headings"), "{err}");
        assert!(Document::parse(&serde_json::json!({"frame": "boxed"})).is_err());
        assert!(Document::parse(&serde_json::json!({"headings": "roman"})).is_err());
        assert!(Document::parse(&serde_json::json!("a title")).is_err());
    }

    #[test]
    fn a_heading_is_numbered_with_its_kind_or_plain() {
        let numbered = Document::default();
        assert_eq!(
            numbered.section_heading("Load", "table", Some(3)),
            "3. Load (table)"
        );
        assert_eq!(
            numbered.section_heading("Intro", "text", None),
            "Intro (text)"
        );
        let plain = Document {
            headings: Headings::Plain,
            ..Default::default()
        };
        assert_eq!(plain.section_heading("Load", "table", Some(3)), "Load");
    }

    #[test]
    fn a_child_overrides_only_what_it_sets() {
        let mut base = Document {
            title: Some("Base".into()),
            frame: Frame::Minimal,
            ..Default::default()
        };
        base.merge_from(&Document {
            subtitle: Some("Sub".into()),
            headings: Headings::Plain,
            ..Default::default()
        });
        assert_eq!(base.title.as_deref(), Some("Base"));
        assert_eq!(base.subtitle.as_deref(), Some("Sub"));
        assert_eq!(base.frame, Frame::Minimal);
        assert_eq!(base.headings, Headings::Plain);
    }
}
