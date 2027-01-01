//! Accent colors as core resolves them. Surfaces and text colors are read
//! from the desktop's `tokens.css`, so no palette value is repeated here.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;

use quickthorn_api::{AccentAdjustment, AccentPalettes, AccentRoles, BackgroundChoice};
use quickthorn_core::{resolve_accent_colors, ACCENT_PRESETS};

const TOKENS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../apps/quickthorn-desktop/frontend/src/styles/tokens.css"
));
const BACKGROUNDS: [BackgroundChoice; 2] = [BackgroundChoice::Standard, BackgroundChoice::Modern];
const EXTREMES: [&str; 12] = [
    "#000000", "#ffffff", "#808080", "#ff0000", "#00ff00", "#0000ff", "#ffff00", "#00ffff",
    "#ff00ff", "#010203", "#fefefe", "#7f7f00",
];
const THEMES: [&str; 3] = ["light", "dark", "night-quickthorn"];

fn declarations(selector: &str) -> HashMap<String, String> {
    let start = TOKENS.find(selector).expect(selector);
    let open = start + TOKENS[start..].find('{').unwrap();
    // Theme blocks hold no nested braces.
    let close = open + TOKENS[open..].find("\n}").unwrap();
    let mut body = TOKENS[open + 1..close].to_owned();
    while let Some(from) = body.find("/*") {
        let to = from + body[from..].find("*/").unwrap() + 2;
        body.replace_range(from..to, "");
    }
    body.split(';')
        .filter_map(|line| line.trim().strip_prefix("--")?.split_once(':'))
        .map(|(role, value)| (role.to_owned(), value.trim().to_owned()))
        .collect()
}

fn palette(theme: &str, background: BackgroundChoice) -> HashMap<String, String> {
    let mut roles = declarations(":root {");
    if theme != "dark" {
        roles.extend(declarations(&format!(":root[data-theme=\"{theme}\"]")));
    }
    if background == BackgroundChoice::Modern {
        roles.extend(declarations(&format!(
            ":root[data-theme=\"{theme}\"][data-background=\"modern\"]"
        )));
    }
    roles
}

fn of<'a>(palettes: &'a AccentPalettes, theme: &str) -> &'a AccentRoles {
    match theme {
        "light" => &palettes.light,
        "dark" => &palettes.dark,
        _ => &palettes.night_quickthorn,
    }
}

fn resolve(accent: &str, background: BackgroundChoice) -> AccentPalettes {
    resolve_accent_colors(accent, background).unwrap()
}

/// `oklch(L C H)` to linear sRGB.
fn oklch_linear(value: &str) -> [f64; 3] {
    let inner = value.strip_prefix("oklch(").expect(value);
    let mut parts = inner.trim_end_matches(')').split_whitespace();
    let mut next = || parts.next().unwrap().parse::<f64>().unwrap();
    let (l, c, h) = (next(), next(), next().to_radians());
    let (a, b) = (c * h.cos(), c * h.sin());
    let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701 * short,
    ]
}

fn to_hex(value: &str) -> String {
    let [r, g, b] = oklch_linear(value).map(|x| {
        let x = x.clamp(0.0, 1.0);
        let encoded = if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round() as u8
    });
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn linear(hex: &str) -> [f64; 3] {
    assert_eq!(hex.len(), 7, "{hex}");
    assert!(hex.starts_with('#'), "{hex}");
    [1, 3, 5].map(|at| {
        let v = f64::from(u8::from_str_radix(&hex[at..at + 2], 16).unwrap()) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn contrast(a: &str, b: &str) -> f64 {
    let luminance = |hex: &str| {
        let [r, g, b] = linear(hex);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// OKLCH chroma and hue (degrees) of an sRGB color.
fn chroma_hue(hex: &str) -> (f64, f64) {
    let [r, g, b] = linear(hex);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
    let b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
    (a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0))
}

#[test]
fn every_preset_and_extreme_color_meets_the_floors_on_all_six_palettes() {
    let mut failures = Vec::new();
    for accent in ACCENT_PRESETS.iter().chain(EXTREMES.iter()) {
        for background in BACKGROUNDS {
            let resolved = resolve(accent, background);
            for theme in THEMES {
                let tokens = palette(theme, background);
                let token = |role: &str| to_hex(&tokens[role]);
                let got = of(&resolved, theme);
                let mut check = |role: &str, fg: &str, on: &str, bg: &str, floor: f64| {
                    let ratio = contrast(fg, bg);
                    if ratio < floor {
                        failures.push(format!(
                            "{accent} {theme} {background:?}: {role} {fg} on {on} {bg} = {ratio:.2}"
                        ));
                    }
                };
                for surface in ["surface-base", "surface-raised", "surface-sunken"] {
                    let bg = token(surface);
                    check("accent", &got.accent, surface, &bg, 4.5);
                    check("accent_hover", &got.accent_hover, surface, &bg, 4.5);
                    // Known and kept: Standard Daylight's approved Brass
                    // edge and outline fall short on the sunken surface.
                    let known = *accent == "brass"
                        && theme == "light"
                        && background == BackgroundChoice::Standard
                        && surface == "surface-sunken";
                    if !known {
                        check("accent_edge", &got.accent_edge, surface, &bg, 3.0);
                        check("cursor_outline", &got.cursor_outline, surface, &bg, 3.0);
                    }
                }
                check("ink", &got.accent_ink, "accent", &got.accent, 4.5);
                check("ink", &got.accent_ink, "hover", &got.accent_hover, 4.5);
                check(
                    "outline",
                    &got.cursor_outline,
                    "cursor",
                    &got.cursor_bg,
                    3.0,
                );
                for role in ["text-primary", "text-secondary"] {
                    check(role, &token(role), "cursor", &got.cursor_bg, 4.5);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hovering_an_accent_fill_always_changes_it() {
    for accent in ACCENT_PRESETS.iter().chain(EXTREMES.iter()) {
        for background in BACKGROUNDS {
            let resolved = resolve(accent, background);
            for theme in THEMES {
                let got = of(&resolved, theme);
                assert_ne!(
                    got.accent, got.accent_hover,
                    "{accent} {background:?} {theme}"
                );
            }
        }
    }
}

#[test]
fn every_named_accent_has_its_own_color() {
    for background in BACKGROUNDS {
        for theme in THEMES {
            let colors: std::collections::HashSet<_> = ACCENT_PRESETS
                .iter()
                .map(|name| of(&resolve(name, background), theme).accent.clone())
                .collect();
            assert_eq!(colors.len(), ACCENT_PRESETS.len(), "{background:?} {theme}");
        }
    }
}

#[test]
fn the_hue_of_a_colorful_accent_is_kept() {
    for accent in EXTREMES
        .iter()
        .chain(["#2a9d8f", "#7a1fa2", "#c0392b"].iter())
    {
        let (chroma, hue) = chroma_hue(accent);
        if chroma < 0.05 {
            continue;
        }
        for background in BACKGROUNDS {
            let resolved = resolve(accent, background);
            for theme in THEMES {
                let got = of(&resolved, theme);
                for color in [&got.accent, &got.accent_edge, &got.cursor_outline] {
                    let (now, turned) = chroma_hue(color);
                    // 8-bit rounding turns the hue of a weak color the most.
                    if now < 0.05 {
                        continue;
                    }
                    let apart = ((turned - hue + 540.0).rem_euclid(360.0) - 180.0).abs();
                    assert!(apart < 3.0, "{accent} {theme}: {color} turned {apart:.1}");
                }
            }
        }
    }
}

#[test]
fn near_grays_stay_neutral() {
    for accent in ["#000000", "#ffffff", "#808080", "#010203", "#fefefe"] {
        for background in BACKGROUNDS {
            let resolved = resolve(accent, background);
            for theme in THEMES {
                let got = of(&resolved, theme);
                for color in [&got.accent, &got.accent_edge, &got.cursor_bg] {
                    let (chroma, _) = chroma_hue(color);
                    assert!(chroma < 0.02, "{accent} {theme}: {color} is tinted");
                }
            }
        }
    }
}

#[test]
fn a_color_is_reported_lighter_or_darker_per_theme() {
    for background in BACKGROUNDS {
        let yellow = resolve("#ffff00", background);
        assert_eq!(yellow.light.adjustment, AccentAdjustment::Darker);
        assert_eq!(yellow.dark.adjustment, AccentAdjustment::None);
        assert_eq!(yellow.dark.accent, "#ffff00");

        let gray = resolve("#808080", background);
        assert_eq!(gray.light.adjustment, AccentAdjustment::Darker);
        assert_eq!(gray.dark.adjustment, AccentAdjustment::Lighter);
        assert_eq!(gray.night_quickthorn.adjustment, AccentAdjustment::Lighter);

        for preset in ACCENT_PRESETS {
            let resolved = resolve(preset, background);
            for theme in THEMES {
                assert_eq!(of(&resolved, theme).adjustment, AccentAdjustment::None);
            }
        }
    }
}

#[test]
fn closeness_to_selection_and_warnings_is_reported() {
    for background in BACKGROUNDS {
        for theme in THEMES {
            // The Modern themes no longer share Standard's blue controls.
            let color = match background {
                BackgroundChoice::Standard => "#1a73e8".to_owned(),
                BackgroundChoice::Modern => to_hex(&palette(theme, background)["action-fill"]),
            };
            let matching = resolve(&color, background);
            assert!(of(&matching, theme).close_to_selection, "{theme}");
            assert!(!of(&matching, theme).close_to_warning, "{theme}");
            for preset in ACCENT_PRESETS {
                let resolved = resolve(preset, background);
                assert!(
                    !of(&resolved, theme).close_to_selection,
                    "{preset} {theme} {background:?}"
                );
                assert!(
                    !of(&resolved, theme).close_to_warning,
                    "{preset} {theme} {background:?}"
                );
            }
        }
        assert!(resolve("#c0392b", background).light.close_to_warning);
    }
}

#[test]
fn brass_is_exactly_what_tokens_css_draws() {
    for background in BACKGROUNDS {
        let resolved = resolve("brass", background);
        for theme in THEMES {
            let tokens = palette(theme, background);
            let got = of(&resolved, theme);
            for (role, color) in [
                ("accent", &got.accent),
                ("accent-hover", &got.accent_hover),
                ("accent-ink", &got.accent_ink),
                ("accent-edge", &got.accent_edge),
                ("cursor-outline", &got.cursor_outline),
                ("cursor-bg", &got.cursor_bg),
            ] {
                assert_eq!(
                    color,
                    &to_hex(&tokens[role]),
                    "{theme} {background:?} {role}"
                );
            }
        }
    }
}

#[test]
fn a_value_that_is_not_an_accent_is_refused() {
    let error = resolve_accent_colors("turquoise", BackgroundChoice::Standard).unwrap_err();
    assert!(error.to_string().contains("ui.accent"), "{error}");
}
