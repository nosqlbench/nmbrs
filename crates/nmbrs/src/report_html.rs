// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The HTML document of a report (SRD-116 §7): one self-contained
//! `.html` file beside each markdown report file, for a reader who
//! was sent the report and has nothing else.
//!
//! A markdown page is patched a section at a time. An HTML document
//! has no parts on disk to patch from, so it is put together in
//! memory and written whole:
//!
//! 1. A render of the whole report calls [`begin`].
//! 2. Each renderer hands over what it drew for an item routed
//!    `to: html`, as a [`section`]: the text renderer its prose
//!    ([`prose()`]), the table renderer its table, the stat renderer
//!    its tiles, the plot renderer its chart ([`chart()`]).
//! 3. The framing pass, which knows the document's title and the
//!    session's Run Details, calls [`write()`].
//!
//! A render of part of a report never calls [`begin`]. What its items
//! hand over is not kept, and [`write()`] says that the document was
//! left as it was and which command rewrites it.
//!
//! Nothing in a document is fetched and nothing in it tells when it
//! was written: the same session and report give the same bytes.

mod chart;
mod prose;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nmbrs_workload::report::Document;
use nmbrs_workload::report::document::{DEFAULT_TITLE, Frame};

pub(crate) use chart::{Mark, chart};
pub(crate) use prose::prose;

use crate::palette::{LIGHT_DARK, Palette, SURFACES};

const STYLE: &str = include_str!("report_html/page.css");
const SCRIPT: &str = include_str!("report_html/page.js");

/// One section of a document: what one item, or one rendering of a
/// split item, drew.
#[derive(Debug, Clone, PartialEq)]
struct Section {
    /// The markdown report file the item targets (`summary.md`); its
    /// document is the file of the same stem.
    file: String,
    /// The section's anchor: the one it has in the markdown page.
    anchor: String,
    /// Its heading, as the markdown page words it.
    heading: String,
    /// Its body, as HTML.
    body: String,
}

/// What a render has handed over so far.
struct Collected {
    /// Whether a render of the whole report is under way.
    whole: bool,
    sections: Vec<Section>,
    /// Whether an item was handed over outside one.
    left: bool,
}

static COLLECTED: Mutex<Collected> = Mutex::new(Collected {
    whole: false,
    sections: Vec::new(),
    left: false,
});

fn collected() -> std::sync::MutexGuard<'static, Collected> {
    COLLECTED.lock().unwrap_or_else(|e| e.into_inner())
}

/// A render of the whole report begins: what follows is a document.
pub(crate) fn begin() {
    let mut page = collected();
    page.whole = true;
    page.left = false;
    page.sections.clear();
}

/// Hand over what an item drew. `report_file` is the markdown file
/// the item targets; `anchor` and `heading` are the section's in that
/// file; `body` is HTML.
///
/// A section handed over twice (an item rendered again in one render)
/// is the later one, where the earlier stood.
pub(crate) fn section(report_file: &Path, anchor: &str, heading: &str, body: String) {
    let mut page = collected();
    if !page.whole {
        page.left = true;
        return;
    }
    let file = report_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| crate::report_frame::DEFAULT_FILE.to_string());
    let new = Section {
        file,
        anchor: anchor.to_string(),
        heading: heading.to_string(),
        body,
    };
    match page
        .sections
        .iter_mut()
        .find(|s| s.file == new.file && s.anchor == new.anchor)
    {
        Some(old) => *old = new,
        None => page.sections.push(new),
    }
}

/// What the framing pass knows that a document needs.
pub(crate) struct Framed<'a> {
    /// Where the report's files are.
    pub out_dir: &'a Path,
    /// The document the report declares, its title and subtitle
    /// filled.
    pub document: &'a Document,
    /// The report files that have a label of their own, which titles
    /// them in place of the document's title.
    pub labels: &'a BTreeMap<String, Option<String>>,
    /// The Run Details table, as markdown.
    pub details: Option<&'a str>,
}

/// Write the documents of the render that just ended, one for each
/// report file an item routed `to: html` targets, and return their
/// paths. A render of part of a report writes none.
pub(crate) fn write(framed: &Framed<'_>) -> Vec<PathBuf> {
    let (whole, sections, left) = {
        let mut page = collected();
        let taken = (page.whole, std::mem::take(&mut page.sections), page.left);
        page.whole = false;
        page.left = false;
        taken
    };
    if !whole {
        if left {
            eprintln!(
                "nmbrs report: the HTML document is written whole, by a render of the whole \
                 report, and this one rendered part of it. The document is as it was; \
                 `nmbrs report all --to html` writes it again"
            );
        }
        return Vec::new();
    }
    let mut files: Vec<&str> = Vec::new();
    for section in &sections {
        if !files.contains(&section.file.as_str()) {
            files.push(&section.file);
        }
    }
    let mut written = Vec::new();
    for file in files {
        let title = framed
            .labels
            .get(file)
            .and_then(|label| label.as_deref())
            .or(framed.document.title.as_deref())
            .unwrap_or(DEFAULT_TITLE);
        let of_file: Vec<&Section> = sections.iter().filter(|s| s.file == file).collect();
        let text = document(
            title,
            framed.document.subtitle.as_deref(),
            framed.document.frame,
            framed.details,
            &of_file,
        );
        let path = framed.out_dir.join(Path::new(file).with_extension("html"));
        match std::fs::write(&path, text) {
            Ok(()) => {
                nmbrs_runtime::report_manifest::wrote_artifact(&path);
                eprintln!("report: {}", path.display());
                written.push(path);
            }
            Err(e) => eprintln!(
                "nmbrs report: failed to write the HTML document '{}': {e}",
                path.display()
            ),
        }
    }
    written
}

/// One document: the title block, then the sections in the order they
/// were rendered, with Run Details where the document's frame puts it.
fn document(
    title: &str,
    subtitle: Option<&str>,
    frame: Frame,
    details: Option<&str>,
    sections: &[&Section],
) -> String {
    let details = details.map(|markdown| {
        format!(
            "<section id=\"run_details\">\n<h2>Run Details</h2>\n<div class=\"scroll\">{}</div>\n\
             </section>\n",
            prose(markdown)
        )
    });
    let mut out = String::new();
    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str(&format!("<title>{}</title>\n", escape(title)));
    out.push_str("<style>\n");
    out.push_str(&palette_css());
    out.push_str(STYLE);
    out.push_str("</style>\n</head>\n<body>\n<header>\n");
    out.push_str(&format!("<h1>{}</h1>\n", escape(title)));
    if let Some(subtitle) = subtitle {
        out.push_str(&format!("<p class=\"subtitle\">{}</p>\n", escape(subtitle)));
    }
    out.push_str("</header>\n<main>\n");
    if let (Frame::Session, Some(details)) = (frame, &details) {
        out.push_str(details);
    }
    for section in sections {
        out.push_str(&format!(
            "<section id=\"{}\">\n<h2>{}</h2>\n{}\n</section>\n",
            escape(&section.anchor),
            escape(&section.heading),
            section.body.trim_end()
        ));
    }
    if let (Frame::Minimal, Some(details)) = (frame, &details) {
        out.push_str(details);
    }
    out.push_str("</main>\n<script>\n");
    out.push_str(SCRIPT);
    out.push_str("</script>\n</body>\n</html>\n");
    out
}

/// The colours of a document: its surface and its eight series, each
/// with a step for a light page and one for a dark page, and the rules
/// that put them on a chart.
///
/// A chart is drawn once, with the light steps, as presentation
/// attributes (`stroke="#257DE0"`). A rule here matches each such
/// attribute and gives it the variable that holds the step for the
/// reader's theme, so nothing in the chart is rewritten.
fn palette_css() -> String {
    let lower = |c: (u8, u8, u8)| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
    let vars = |steps: Palette, surface: (u8, u8, u8)| {
        let mut out = format!("--surface:{};", lower(surface));
        for (i, step) in steps.iter().enumerate() {
            out.push_str(&format!("--s{}:{};", i + 1, lower(*step)));
        }
        out
    };
    let mut css = format!(
        ":root{{{}}}\n@media (prefers-color-scheme: dark){{:root{{{}}}}}\n",
        vars(LIGHT_DARK.light, SURFACES.0),
        vars(LIGHT_DARK.dark, SURFACES.1)
    );
    for (i, step) in LIGHT_DARK.light.iter().enumerate() {
        let drawn = attribute_colour(*step);
        let n = i + 1;
        css.push_str(&format!(
            ".chart [fill=\"{drawn}\"]{{fill:var(--s{n})}}\
             .chart [stroke=\"{drawn}\"]{{stroke:var(--s{n})}}\n"
        ));
    }
    css
}

/// A colour as the chart's drawing writes it in an attribute.
pub(crate) fn attribute_colour(c: (u8, u8, u8)) -> String {
    format!("#{:02X}{:02X}{:02X}", c.0, c.1, c.2)
}

/// Text as HTML text, and as the value of a quoted attribute.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}
