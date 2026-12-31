// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! A text item's markdown as HTML.

use pulldown_cmark::{Event, Options, Parser, html};

/// Markdown as HTML: CommonMark, with tables.
///
/// Raw HTML in the markdown is shown as the text it is, and is not
/// interpreted. A report is rendered from a session someone else may
/// have recorded, and the page it becomes is opened by a reader who
/// trusts it no further than its words.
pub(crate) fn prose(markdown: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    let events = Parser::new_ext(markdown, options).map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Event::Text(raw),
        other => other,
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}
