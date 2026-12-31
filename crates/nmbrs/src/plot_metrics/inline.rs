// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What a plot needs before it can stand in an HTML document
//! (SRD-116 §7).

use crate::palette::{LIGHT_DARK_NAME, two_mode};

/// Check the palette a plot declares against the document it is going
/// into. A document follows its reader's theme, so its charts are
/// drawn in the palette that has a step for each background. A plot
/// that names no palette takes that one; a plot that names another is
/// refused, with the one that holds.
pub(super) fn palette(declared: Option<&str>) -> Result<(), String> {
    match declared {
        None => Ok(()),
        Some(name) if two_mode(name).is_some() => Ok(()),
        Some(name) => Err(format!(
            "palette `{name}` has one set of steps, chosen for a white background, and an HTML \
             document follows its reader's theme, light or dark. `palette={LIGHT_DARK_NAME}` has \
             a step for each; with no palette named, a plot that goes to `html` is drawn in it"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::palette;

    #[test]
    fn a_document_takes_the_palette_with_a_step_for_each_theme() {
        assert!(palette(None).is_ok());
        assert!(palette(Some("light_dark")).is_ok());
        let e = palette(Some("wong")).unwrap_err();
        assert!(
            e.contains("palette `wong` has one set of steps") && e.contains("`palette=light_dark`"),
            "{e}"
        );
        // An index names one of the single-step palettes.
        assert!(palette(Some("3")).is_err());
    }
}
