//! rustc --edition 2021 --test -O tests/theme.rs -o build/theme-test && build/theme-test
#[path = "../src/theme.rs"]
mod theme;

/// The contrast of two colors as in the web's accessibility rules (WCAG 2), from 1 to 21.
fn contrast(a: u32, b: u32) -> f64 {
    let light = |color: u32| {
        let part = |shift: u32| {
            let v = (color >> shift & 255) as f64 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn everything_can_be_read() {
    let mut failed = vec![];
    for t in &theme::THEMES {
        for (what, a, b, least) in [
            ("text", t.fg, t.bg, 7.0), ("text on a button", t.fg, t.panel, 7.0), ("text in a field", t.fg, t.field, 7.0),
            ("text on a pressed button", t.fg, t.accent, 3.0), ("text on today", t.fg, t.second, 4.5),
            ("small text", t.dim, t.bg, 4.5), ("warning", t.warning, t.bg, 4.5), ("label", t.accent, t.bg, 2.6),
            ("slider", t.accent, t.panel, 2.0), ("button", t.panel, t.bg, 1.15),
        ] {
            if contrast(a, b) < least { failed.push(format!("{} {what}: {:.2} < {least}", t.name, contrast(a, b))); }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn a_wrong_number_is_harmless() {
    theme::choose(255);
    assert_eq!(theme::theme().name, theme::THEMES[0].name);
    theme::choose(3);
    assert_eq!(theme::theme().name, "Sunset");
}
