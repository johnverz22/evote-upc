//! Contrast gate for the palette tokens (docs/ui-revision-plan.md, phase 2).
//!
//! Reads `styles/tokens.css`, the hand-edited source of the colours, builds the
//! light and the dark palette, and fails when a pair drops below WCAG AA:
//! 4.5:1 for text and 3:1 for control outlines and the focus ring. The
//! generated `assets/app.css` is held equal to its sources by the CSS
//! regeneration check, so this covers what ships.

use std::collections::BTreeMap;

const TOKENS: &str = include_str!("../styles/tokens.css");

type Palette = BTreeMap<String, [u8; 3]>;

/// Every colour token. Each must exist in both modes.
const NAMES: [&str; 15] = [
    "primary",
    "on-primary",
    "secondary",
    "bg",
    "surface",
    "text",
    "muted",
    "border",
    "divider",
    "ok",
    "ok-bg",
    "warn",
    "warn-bg",
    "error",
    "error-bg",
];

/// `(foreground, background, minimum ratio)`, checked in both modes.
const PAIRS: [(&str, &str, f64); 21] = [
    ("text", "bg", 4.5),
    ("text", "surface", 4.5),
    ("muted", "bg", 4.5),
    ("muted", "surface", 4.5),
    ("on-primary", "primary", 4.5),
    // Links, selected borders and the focus ring are all `secondary`.
    ("secondary", "bg", 4.5),
    ("secondary", "surface", 4.5),
    // Control outlines (WCAG 1.4.11).
    ("border", "bg", 3.0),
    ("border", "surface", 3.0),
    ("ok", "ok-bg", 4.5),
    ("warn", "warn-bg", 4.5),
    ("error", "error-bg", 4.5),
    ("ok", "bg", 4.5),
    ("warn", "bg", 4.5),
    ("error", "bg", 4.5),
    ("ok", "surface", 4.5),
    ("warn", "surface", 4.5),
    ("error", "surface", 4.5),
    ("text", "ok-bg", 4.5),
    ("text", "warn-bg", 4.5),
    ("text", "error-bg", 4.5),
];

fn parse_hex(value: &str) -> [u8; 3] {
    let hex = value
        .strip_prefix('#')
        .unwrap_or_else(|| panic!("not a hex colour: {value}"));
    assert_eq!(hex.len(), 6, "use six-digit hex: {value}");
    let channel = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex digits");
    [channel(0), channel(2), channel(4)]
}

/// Returns `(light, dark)`. Lines inside the `prefers-color-scheme: dark`
/// block are the dark values; the file keeps one declaration per line.
fn palettes() -> (Palette, Palette) {
    let mut light = Palette::new();
    let mut dark = Palette::new();
    let mut in_dark = false;
    for line in TOKENS.lines() {
        if line.contains("prefers-color-scheme: dark") {
            in_dark = true;
        }
        let line = line.trim();
        let Some(rest) = line.strip_prefix("--") else {
            continue;
        };
        let (name, value) = rest.split_once(':').expect("a declaration has a colon");
        let value = value.split(';').next().expect("a value").trim();
        let target = if in_dark { &mut dark } else { &mut light };
        let previous = target.insert(name.to_owned(), parse_hex(value));
        assert!(previous.is_none(), "--{name} is declared twice");
    }
    (light, dark)
}

fn luminance([r, g, b]: [u8; 3]) -> f64 {
    let linear = |channel: u8| {
        let c = f64::from(channel) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn both_modes_define_every_token_and_nothing_else() {
    let (light, dark) = palettes();
    let expected: Vec<&str> = {
        let mut names = NAMES.to_vec();
        names.sort_unstable();
        names
    };
    for (mode, palette) in [("light", &light), ("dark", &dark)] {
        let found: Vec<&str> = palette.keys().map(String::as_str).collect();
        assert_eq!(found, expected, "{mode} palette");
    }
}

#[test]
fn every_pair_meets_its_minimum_contrast_in_light_and_dark() {
    let (light, dark) = palettes();
    let mut failures = Vec::new();
    for (mode, palette) in [("light", &light), ("dark", &dark)] {
        for (foreground, background, minimum) in PAIRS {
            let got = ratio(palette[foreground], palette[background]);
            if got < minimum {
                failures.push(format!(
                    "{mode}: --{foreground} on --{background} is {got:.2}:1, needs {minimum}:1"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn the_divider_stays_a_divider_not_a_control_outline() {
    // The plan keeps #CBD5E1 for row dividers because it is 1.48:1 on white,
    // far below the 3:1 a control outline needs. If it ever becomes a valid
    // outline colour, say so in the plan rather than letting it drift.
    let (light, _) = palettes();
    assert!(ratio(light["divider"], light["bg"]) < 3.0);
    assert!(ratio(light["border"], light["bg"]) >= 3.0);
}
