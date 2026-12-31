// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! Colorblind-safe palettes for `report:` plots (SRD-46).
//!
//! Eight palettes lifted from published sources. White-background-
//! friendly. Stable alphabetical ordering for numeric indexing
//! (`palette=3` → 4th palette, 0-based).
//!
//! Adding a palette later shifts every index downstream of the
//! insertion point — the named form is the recommended user
//! interface; numeric is for terse spec strings.
//!
//! ## Sources
//!
//! - `cividis_5`, `viridis_5` — perceptually uniform colormaps
//!   sampled at 5 evenly-spaced positions.
//! - `ibm` — IBM Design 5-color colorblind palette.
//! - `tol_bright`, `tol_high_contrast`, `tol_light`, `tol_muted`
//!   — Paul Tol's tested-against-CVD sets
//!   (<https://personal.sron.nl/~pault/>).
//! - `wong` — Okabe-Ito 8-color, popularized by Wong's *Nature
//!   Methods* (2011) editorial.
//!
//! One more palette, [`LIGHT_DARK`], has two sets of steps: one chosen
//! for a light page and one for a dark page. It is the palette of the
//! HTML document (SRD-116 §7), which follows the reader's theme. It is
//! named, and has no numeric index, so the indices above stay as they
//! are.

/// One palette entry. `Vec<(u8, u8, u8)>` of sRGB triples.
pub type Palette = &'static [(u8, u8, u8)];

/// Paired (name, palette) entries. Indexed alphabetically by
/// name — the index a numeric `palette=N` resolves to.
pub const PALETTES: &[(&str, Palette)] = &[
    (
        "cividis_5",
        &[
            (0, 32, 76),
            (51, 78, 122),
            (115, 113, 128),
            (180, 158, 102),
            (252, 207, 41),
        ],
    ),
    (
        "ibm",
        &[
            (100, 143, 255),
            (120, 94, 240),
            (220, 38, 127),
            (254, 97, 0),
            (255, 176, 0),
        ],
    ),
    (
        "tol_bright",
        &[
            (68, 119, 170),
            (238, 102, 119),
            (34, 136, 51),
            (204, 187, 68),
            (102, 204, 238),
            (170, 51, 119),
            (187, 187, 187),
        ],
    ),
    (
        "tol_high_contrast",
        &[(221, 170, 51), (187, 85, 102), (0, 68, 136)],
    ),
    (
        "tol_light",
        &[
            (119, 170, 221),
            (153, 221, 255),
            (68, 187, 153),
            (187, 204, 51),
            (170, 170, 0),
            (238, 221, 136),
            (238, 136, 102),
            (255, 170, 187),
            (221, 221, 221),
        ],
    ),
    (
        "tol_muted",
        &[
            (51, 34, 136),
            (136, 204, 238),
            (68, 170, 153),
            (17, 119, 51),
            (153, 153, 51),
            (221, 204, 119),
            (204, 102, 119),
            (136, 34, 85),
            (170, 68, 153),
            (221, 221, 221),
        ],
    ),
    (
        "viridis_5",
        &[
            (68, 1, 84),
            (59, 82, 139),
            (33, 144, 141),
            (94, 201, 98),
            (253, 231, 37),
        ],
    ),
    (
        "wong",
        // The eight Okabe-Ito colours, ordered for charts: blue and
        // orange lead, so one series and two series read as colour;
        // black comes last, where it marks an eighth series and is
        // never the default ink of a single line. Yellow, the weakest
        // on a white background, sits just ahead of it.
        &[
            (0, 114, 178),
            (230, 159, 0),
            (0, 158, 115),
            (213, 94, 0),
            (204, 121, 167),
            (86, 180, 233),
            (240, 228, 66),
            (0, 0, 0),
        ],
    ),
];

/// The name of the palette with steps for a light page and for a dark
/// one.
pub const LIGHT_DARK_NAME: &str = "light_dark";

/// A palette of eight series, each with a step for a light page and a
/// step for a dark one: the same hue, stepped for the background it is
/// drawn on.
///
/// The order is part of it. Neighbours in this order stay apart for
/// readers with protanopia and deuteranopia as well as for full-colour
/// vision, on each background; the tests below measure that, and the
/// contrast of each step against its page. Four of the light steps
/// (orange, aqua, yellow, magenta) sit under 3:1 on white, which is why
/// the HTML document lists every chart's points as a table.
pub struct TwoMode {
    /// The steps for a light page, which are also what a PNG or SVG
    /// artifact on its white background is drawn with.
    pub light: Palette,
    /// The steps for a dark page.
    pub dark: Palette,
}

/// The page surfaces [`LIGHT_DARK`] was chosen against: light, dark.
pub const SURFACES: ((u8, u8, u8), (u8, u8, u8)) = ((0xff, 0xff, 0xff), (0x19, 0x19, 0x19));

/// The palette named [`LIGHT_DARK_NAME`].
pub const LIGHT_DARK: TwoMode = TwoMode {
    light: &[
        (0x25, 0x7d, 0xe0), // blue
        (0xf4, 0x72, 0x30), // orange
        (0x00, 0xb8, 0x94), // aqua
        (0xf2, 0xa6, 0x00), // yellow
        (0xee, 0x7f, 0xac), // magenta
        (0x00, 0x8a, 0x17), // green
        (0x6a, 0x4c, 0xe2), // violet
        (0xec, 0x46, 0x47), // red
    ],
    dark: &[
        (0x33, 0x8c, 0xed),
        (0xe7, 0x66, 0x24),
        (0x00, 0xa8, 0x88),
        (0xd2, 0x8e, 0x05),
        (0xe2, 0x4d, 0x8b),
        (0x0a, 0xac, 0x23),
        (0x98, 0x87, 0xef),
        (0xeb, 0x62, 0x63),
    ],
};

/// The two-mode palette `spec` names, when it names one.
pub fn two_mode(spec: &str) -> Option<&'static TwoMode> {
    (spec == LIGHT_DARK_NAME).then_some(&LIGHT_DARK)
}

/// Default palette when `Style.palette` is unset everywhere up
/// the cascade.
pub const DEFAULT_PALETTE_NAME: &str = "wong";

/// Resolve a palette by name OR by numeric index.
///
/// Numeric strings parse as 0-based indexes into [`PALETTES`].
/// Names match case-sensitively. Returns `None` for unknown
/// names and out-of-range indexes; callers should fall back to
/// [`DEFAULT_PALETTE_NAME`] in that case (with a warning).
///
/// A two-mode palette resolves to its light steps: what is drawn on a
/// white background.
pub fn resolve(spec: &str) -> Option<Palette> {
    if let Ok(idx) = spec.parse::<usize>() {
        return PALETTES.get(idx).map(|(_, p)| *p);
    }
    if let Some(two) = two_mode(spec) {
        return Some(two.light);
    }
    PALETTES.iter().find(|(n, _)| *n == spec).map(|(_, p)| *p)
}

/// Returns the palette to use given a [`Style`](nmbrs_workload::report::Style)'s `palette`
/// field — falling back through default and emitting a warning
/// to stderr when the requested palette doesn't exist.
pub fn resolve_or_default(spec: Option<&str>) -> Palette {
    if let Some(s) = spec {
        if let Some(p) = resolve(s) {
            return p;
        }
        eprintln!("warning: unknown palette '{s}'; falling back to '{DEFAULT_PALETTE_NAME}'");
    }
    resolve(DEFAULT_PALETTE_NAME).expect("default palette must resolve")
}

/// Convert a palette tuple to plotters' `RGBColor`.
pub fn rgb(c: (u8, u8, u8)) -> plotters::style::RGBColor {
    plotters::style::RGBColor(c.0, c.1, c.2)
}

/// Pick one color from a palette by series index, wrapping when
/// the palette runs out. Series order is the renderer's
/// (deterministic by series tuple).
pub fn series_color(palette: Palette, series_idx: usize) -> plotters::style::RGBColor {
    rgb(palette[series_idx % palette.len()])
}

/// Distinct point-marker shapes, cycled per series for
/// literature-style plots where lines must be told apart by point
/// shape (grayscale print, dense overlap, color-blind readers) and
/// not just hue. Order is chosen so adjacent series differ
/// maximally; every name is one the renderer knows (the marker
/// `match` in `plot_metrics`). The legend swatch carries the same
/// shape, so shape→series is recoverable from the key.
pub const MARKER_CYCLE: &[&str] = &["circle", "square", "triangle", "diamond"];

/// Pick one marker shape by series index, wrapping when the cycle
/// runs out. Parallel to [`series_color`]: a plot's `marker: auto`
/// resolves each series to `series_marker(idx)`, giving every line a
/// distinct point shape the way colors are distinct per series.
pub fn series_marker(series_idx: usize) -> &'static str {
    MARKER_CYCLE[series_idx % MARKER_CYCLE.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alphabetical_order() {
        let names: Vec<_> = PALETTES.iter().map(|(n, _)| *n).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "PALETTES must be alphabetical");
    }

    #[test]
    fn lookup_by_name() {
        assert!(resolve("wong").is_some());
        assert_eq!(resolve("wong").unwrap().len(), 8);
        assert_eq!(resolve("tol_high_contrast").unwrap().len(), 3);
        assert!(resolve("nonexistent").is_none());
    }

    #[test]
    fn lookup_by_index() {
        // 0 = cividis_5 (alphabetically first).
        assert_eq!(resolve("0"), resolve("cividis_5"));
        // 7 = wong (last).
        assert_eq!(resolve("7"), resolve("wong"));
        assert!(resolve("99").is_none());
    }

    #[test]
    fn series_wraps_at_palette_length() {
        let p = resolve("tol_high_contrast").unwrap();
        let a = series_color(p, 0);
        let b = series_color(p, 3);
        // 3 wraps to index 0.
        assert_eq!((a.0, a.1, a.2), (b.0, b.1, b.2));
    }

    #[test]
    fn default_resolves() {
        assert!(resolve(DEFAULT_PALETTE_NAME).is_some());
    }

    #[test]
    fn the_two_mode_palette_is_named_and_has_no_index() {
        assert_eq!(resolve(LIGHT_DARK_NAME), Some(LIGHT_DARK.light));
        assert_eq!(LIGHT_DARK.light.len(), LIGHT_DARK.dark.len());
        // The numbered palettes are the ones they were.
        assert_eq!(resolve("7"), resolve("wong"));
        assert!(resolve("8").is_none());
        assert!(two_mode("wong").is_none());
    }
}

#[cfg(test)]
mod two_mode_checks;
