// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The measurements [`LIGHT_DARK`](super::LIGHT_DARK) is held to.
//!
//! A categorical palette is checked by computing, not by looking. For
//! each of its two sets of steps, against the page it is drawn on:
//!
//! - every step sits in a lightness band (OKLCH L) and above a chroma
//!   floor, so none reads as grey or sinks into the page;
//! - neighbours in series order stay apart, as a distance in OKLab
//!   (×100), for full-colour vision and under simulated protanopia and
//!   deuteranopia (Machado, Oliveira and Fernandes 2009, severity 1);
//! - each step's WCAG contrast against its page is measured. On the
//!   dark page every step clears 3:1. On the light page four do not,
//!   and the test pins which, since the HTML document's table under
//!   each chart is what answers for them.
//!
//! The thresholds are those of the published method the palette comes
//! from. Changing a step means these are run again.

use super::{LIGHT_DARK, Palette, SURFACES};

/// OKLCH lightness band of a mark on a light page, and on a dark one.
const BAND_LIGHT: (f64, f64) = (0.43, 0.78);
const BAND_DARK: (f64, f64) = (0.48, 0.70);
/// Below this chroma a hue reads as grey.
const CHROMA_FLOOR: f64 = 0.10;
/// Least distance between neighbours under simulated colour-vision
/// deficiency, and under full-colour vision.
const CVD_TARGET: f64 = 8.0;
const NORMAL_FLOOR: f64 = 15.0;
/// WCAG contrast of a mark against its page.
const CONTRAST_MIN: f64 = 3.0;

const PROTAN: [[f64; 3]; 3] = [
    [0.152286, 1.052583, -0.204868],
    [0.114503, 0.786281, 0.099216],
    [-0.003882, -0.048116, 1.051998],
];
const DEUTAN: [[f64; 3]; 3] = [
    [0.367322, 0.860646, -0.227968],
    [0.280085, 0.672501, 0.047413],
    [-0.011820, 0.042940, 0.968881],
];

type Rgb = (u8, u8, u8);

fn linear(c: Rgb) -> [f64; 3] {
    let one = |v: u8| {
        let v = f64::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [one(c.0), one(c.1), one(c.2)]
}

fn luminance(c: Rgb) -> f64 {
    let [r, g, b] = linear(c);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn oklab([r, g, b]: [f64; 3]) -> [f64; 3] {
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

/// A colour as a reader with the deficiency `matrix` models sees it.
fn simulated(c: Rgb, matrix: &[[f64; 3]; 3]) -> [f64; 3] {
    let rgb = linear(c);
    let row = |m: &[f64; 3]| (m[0] * rgb[0] + m[1] * rgb[1] + m[2] * rgb[2]).clamp(0.0, 1.0);
    [row(&matrix[0]), row(&matrix[1]), row(&matrix[2])]
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let (a, b) = (oklab(a), oklab(b));
    100.0 * ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// The steps whose contrast against `surface` is under 3:1, by index.
fn under_contrast(steps: Palette, surface: Rgb) -> Vec<usize> {
    (0..steps.len())
        .filter(|&i| contrast(steps[i], surface) < CONTRAST_MIN)
        .collect()
}

fn check(steps: Palette, band: (f64, f64), mode: &str) {
    for (i, &step) in steps.iter().enumerate() {
        let [l, a, b] = oklab(linear(step));
        assert!(
            (band.0..=band.1).contains(&l),
            "{mode} step {i}: lightness {l:.3} is outside {band:?}"
        );
        let chroma = a.hypot(b);
        assert!(
            chroma >= CHROMA_FLOOR,
            "{mode} step {i}: chroma {chroma:.3} reads as grey"
        );
    }
    for i in 0..steps.len() - 1 {
        let (a, b) = (steps[i], steps[i + 1]);
        let normal = distance(linear(a), linear(b));
        assert!(
            normal >= NORMAL_FLOOR,
            "{mode} steps {i} and {}: {normal:.1} apart for full-colour vision",
            i + 1
        );
        for (name, matrix) in [("protanopia", &PROTAN), ("deuteranopia", &DEUTAN)] {
            let apart = distance(simulated(a, matrix), simulated(b, matrix));
            assert!(
                apart >= CVD_TARGET,
                "{mode} steps {i} and {}: {apart:.1} apart under {name}",
                i + 1
            );
        }
    }
}

#[test]
fn the_light_steps_hold_on_a_light_page() {
    check(LIGHT_DARK.light, BAND_LIGHT, "light");
    // Orange, aqua, yellow and magenta: the table under each chart of
    // the HTML document answers for these.
    assert_eq!(under_contrast(LIGHT_DARK.light, SURFACES.0), [1, 2, 3, 4]);
}

#[test]
fn the_dark_steps_hold_on_a_dark_page() {
    check(LIGHT_DARK.dark, BAND_DARK, "dark");
    assert!(under_contrast(LIGHT_DARK.dark, SURFACES.1).is_empty());
}

#[test]
fn the_measure_tells_a_palette_that_does_not_hold() {
    // The default palette of the PNG artifact ends in yellow and
    // black: black cannot be seen on a dark page.
    let wong = super::resolve("wong").unwrap();
    assert!(under_contrast(wong, SURFACES.1).contains(&7));
    assert!(under_contrast(wong, SURFACES.0).contains(&6));
}
