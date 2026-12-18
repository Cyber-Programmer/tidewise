//! Every text/background pair from docs/design/tokens.md must stay at least 4.5:1 (WCAG AA).
//! Reads the real colours from ui/theme.slint, so this test can't drift from the app.

use std::collections::HashMap;
use tidewise_core::contrast::{contrast_ratio, parse_hex};

const MIN_RATIO: f64 = 4.5;

/// Graphics (the bar of Storage), not text: WCAG 1.4.11 asks 3:1. They are only for the bar and its labels, never for
/// buttons, and always have a name and a size beside them.
const MIN_GRAPHIC_RATIO: f64 = 3.0;

/// (data colour token, background token), from the "Data colours" table in docs/design/tokens.md.
const DATA_PAIRS: [(&str, &str); 3] = [
    ("data-indigo", "surface"),
    ("data-teal", "surface"),
    ("data-plum", "surface"),
];

/// (text token, background token), from the "Contrast pairs" table in docs/design/tokens.md.
const PAIRS: [(&str, &str); 22] = [
    ("text", "bg"),
    ("text", "surface"),
    ("text-2", "surface"),
    ("text-3", "surface"),
    ("text-3", "bg"),
    ("text-3", "surface-2"),
    ("accent", "surface"),
    ("accent", "bg"),
    ("on-accent", "accent"),
    ("warning", "surface"),
    ("warning", "warning-bg"),
    ("danger-text", "surface"),
    ("danger-text", "bg"),
    ("on-danger", "danger"),
    ("text-2", "chip"),
    ("text", "nav-active"),
    ("bg", "text"),
    ("text-2", "control-border"),
    ("accent-hover", "tide-fill"),
    ("text", "note-bg"),
    ("text-2", "note-bg"),
    ("warning", "note-bg"),
];

/// Reads `out property <color> name: #RRGGBB;` lines from ui/theme.slint.
fn theme_colours() -> HashMap<String, [u8; 3]> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/ui/theme.slint");
    let source = std::fs::read_to_string(path).expect("read ui/theme.slint");
    let mut colours = HashMap::new();
    for line in source.lines().map(str::trim) {
        if line.starts_with("//") {
            continue;
        }
        let Some(rest) = line.strip_prefix("out property <color> ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once(": ") else {
            continue;
        };
        let rgb = parse_hex(value.trim_end_matches(';'))
            .unwrap_or_else(|| panic!("{name}: not a #RRGGBB colour: {value:?}"));
        colours.insert(name.to_string(), rgb);
    }
    colours
}

#[test]
fn theme_has_all_26_colours() {
    assert_eq!(theme_colours().len(), 26);
}

#[test]
fn every_data_colour_reaches_3_to_1_on_the_panel() {
    let colours = theme_colours();
    let mut failures = Vec::new();
    for (fg, bg) in DATA_PAIRS {
        let (Some(&f), Some(&b)) = (colours.get(fg), colours.get(bg)) else {
            failures.push(format!("{fg} on {bg}: token missing from theme.slint"));
            continue;
        };
        let ratio = contrast_ratio(f, b);
        if ratio < MIN_GRAPHIC_RATIO {
            failures.push(format!("{fg} on {bg}: {ratio:.2} < {MIN_GRAPHIC_RATIO}"));
        }
    }
    assert!(
        failures.is_empty(),
        "contrast failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn every_text_pair_meets_wcag_aa() {
    let colours = theme_colours();
    let mut failures = Vec::new();
    for (fg, bg) in PAIRS {
        let (Some(&f), Some(&b)) = (colours.get(fg), colours.get(bg)) else {
            failures.push(format!("{fg} on {bg}: token missing from theme.slint"));
            continue;
        };
        let ratio = contrast_ratio(f, b);
        if ratio < MIN_RATIO {
            failures.push(format!("{fg} on {bg}: {ratio:.2} < {MIN_RATIO}"));
        }
    }
    assert!(
        failures.is_empty(),
        "contrast failures:\n{}",
        failures.join("\n")
    );
}
