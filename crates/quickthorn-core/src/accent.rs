//! Accent colors: one accent, resolved to readable colors for every theme
//! and background.
//!
//! A color keeps its hue. Its saturation drops only as far as sRGB needs, and
//! its lightness moves away from the background only as far as the contrast
//! floor needs. Brass is not computed: it is what `tokens.css` draws.
//!
//! Colors here are OKLCH triples `[lightness, chroma, hue]`, as in
//! `tokens.css`. A test fails when [`PALETTES`] and that file differ.

use quickthorn_api::{AccentAdjustment, AccentPalettes, AccentRoles, BackgroundChoice};

use crate::settings::{parse_accent, SettingsError};

type Oklch = [f64; 3];

/// The six accent roles.
#[derive(Clone, Copy)]
struct Roles<T> {
    accent: T,
    hover: T,
    ink: T,
    edge: T,
    outline: T,
    cursor_bg: T,
}

/// What the module needs to know about one theme and background.
struct Palette {
    /// Base, raised and sunken surface.
    surfaces: [Oklch; 3],
    /// Primary and secondary text.
    text: [Oklch; 2],
    /// Selection and pressed control fills.
    selection: [Oklch; 2],
    /// Danger, attention and notice.
    warnings: [Oklch; 3],
    brass: Roles<Oklch>,
}

const LIGHT: Palette = Palette {
    surfaces: [
        [0.997, 0.0, 264.0],
        [0.9846, 0.0017, 247.8],
        [0.9697, 0.0017, 247.8],
    ],
    text: [[0.2819, 0.0352, 265.7], [0.3345, 0.0274, 270.5]],
    selection: [[0.5441, 0.1935, 257.4], [0.5151, 0.2069, 259.7]],
    warnings: [
        [0.5712, 0.1941, 19.4],
        [0.555, 0.16, 45.0],
        [0.5566, 0.1311, 60.0],
    ],
    brass: Roles {
        accent: [0.5566, 0.1311, 60.0],
        hover: [0.5166, 0.1219, 60.0],
        ink: [1.0, 0.0, 90.0],
        edge: [0.6641, 0.1425, 72.1],
        outline: [0.6698, 0.1595, 58.0],
        cursor_bg: [0.988, 0.024, 85.0],
    },
};
const LIGHT_SOFT: Palette = Palette {
    surfaces: [
        [0.89, 0.017, 86.0],
        [0.94, 0.012, 90.0],
        [0.81, 0.012, 104.0],
    ],
    text: [[0.265, 0.015, 170.0], [0.384, 0.012, 156.0]],
    selection: [[0.48, 0.105, 238.0], [0.46, 0.103, 238.0]],
    warnings: [
        [0.437, 0.158, 18.0],
        [0.419, 0.112, 41.0],
        [0.429, 0.095, 61.0],
    ],
    brass: Roles {
        accent: [0.429, 0.095, 61.0],
        hover: [0.389, 0.085, 61.0],
        ink: [1.0, 0.0, 90.0],
        edge: [0.508, 0.105, 67.0],
        outline: [0.505, 0.111, 58.0],
        cursor_bg: [0.94, 0.034, 76.0],
    },
};
const DARK: Palette = Palette {
    surfaces: [
        [0.21, 0.008, 255.0],
        [0.245, 0.009, 255.0],
        [0.175, 0.007, 255.0],
    ],
    text: [[0.93, 0.005, 255.0], [0.7, 0.012, 255.0]],
    selection: [[0.45, 0.09, 264.0], [0.64, 0.17, 258.0]],
    warnings: [[0.72, 0.16, 25.0], [0.76, 0.15, 45.0], [0.8, 0.13, 80.0]],
    brass: Roles {
        accent: [0.8, 0.13, 80.0],
        hover: [0.84, 0.13, 80.0],
        ink: [0.21, 0.03, 80.0],
        edge: [0.85, 0.13, 80.0],
        outline: [0.86, 0.12, 85.0],
        cursor_bg: [0.265, 0.032, 82.0],
    },
};
const DARK_SOFT: Palette = Palette {
    surfaces: [
        [0.369, 0.045, 170.0],
        [0.411, 0.033, 162.0],
        [0.274, 0.038, 186.0],
    ],
    text: [[0.946, 0.012, 83.0], [0.823, 0.023, 144.0]],
    selection: [[0.493, 0.104, 233.0], [0.684, 0.121, 166.0]],
    warnings: [
        [0.812, 0.11, 29.0],
        [0.835, 0.11, 54.0],
        [0.825, 0.13, 80.0],
    ],
    brass: Roles {
        accent: [0.825, 0.13, 80.0],
        hover: [0.865, 0.13, 80.0],
        ink: [0.21, 0.03, 80.0],
        edge: [0.85, 0.13, 80.0],
        outline: [0.86, 0.12, 85.0],
        cursor_bg: [0.41, 0.034, 76.0],
    },
};
const NIGHT: Palette = Palette {
    surfaces: [
        [0.1951, 0.0259, 247.0],
        [0.2167, 0.0254, 246.7],
        [0.1864, 0.0237, 246.6],
    ],
    text: [[0.9627, 0.0051, 247.9], [0.6217, 0.0089, 253.9]],
    selection: [[0.4462, 0.1848, 261.8], [0.6105, 0.1758, 259.5]],
    warnings: [
        [0.6306, 0.2068, 25.7],
        [0.72, 0.15, 50.0],
        [0.6857, 0.1235, 82.9],
    ],
    brass: Roles {
        accent: [0.6857, 0.1235, 82.9],
        hover: [0.73, 0.1235, 82.9],
        ink: [0.19, 0.03, 83.0],
        edge: [0.8272, 0.1586, 85.2],
        outline: [0.6363, 0.1275, 69.4],
        cursor_bg: [0.24, 0.04, 74.0],
    },
};
const NIGHT_SOFT: Palette = Palette {
    surfaces: [
        [0.368, 0.051, 314.0],
        [0.416, 0.048, 310.0],
        [0.273, 0.063, 281.0],
    ],
    text: [[0.955, 0.006, 260.0], [0.825, 0.032, 300.0]],
    selection: [[0.532, 0.176, 284.0], [0.69, 0.123, 231.0]],
    warnings: [
        [0.815, 0.108, 28.0],
        [0.842, 0.097, 49.0],
        [0.832, 0.122, 84.0],
    ],
    brass: Roles {
        accent: [0.832, 0.122, 84.0],
        hover: [0.875, 0.113, 84.0],
        ink: [0.19, 0.03, 83.0],
        edge: [0.8272, 0.1586, 85.2],
        outline: [0.765, 0.132, 75.0],
        cursor_bg: [0.4, 0.034, 76.0],
    },
};

struct Theme {
    standard: Palette,
    soft: Palette,
    /// Daylight: readable means darker.
    is_light: bool,
    /// How far the current row's fill sits above a Standard and a Soft base.
    row_lift: [f64; 2],
}

const PALETTES: [Theme; 3] = [
    Theme {
        standard: LIGHT,
        soft: LIGHT_SOFT,
        is_light: true,
        row_lift: [-0.012, 0.045],
    },
    Theme {
        standard: DARK,
        soft: DARK_SOFT,
        is_light: false,
        row_lift: [0.05, 0.05],
    },
    Theme {
        standard: NIGHT,
        soft: NIGHT_SOFT,
        is_light: false,
        row_lift: [0.035, 0.035],
    },
];

/// Chroma and hue of the presets other than Brass.
const PRESETS: [(&str, f64, f64); 5] = [
    ("teal", 0.11, 190.0),
    ("green", 0.14, 148.0),
    ("violet", 0.16, 300.0),
    ("pink", 0.17, 345.0),
    ("graphite", 0.012, 255.0),
];

/// Text floor and edge floor, a little above 4.5:1 and 3:1.
const TEXT_FLOOR: f64 = 4.55;
const EDGE_FLOOR: f64 = 3.05;
/// The most color the current row's fill carries.
const ROW_CHROMA: f64 = 0.034;
/// OKLab distance under which a marker reads as the selection color. Every
/// preset is farther than this from every selection and action color.
const CLOSE_TO_SELECTION: f64 = 0.07;
/// OKLab distance under which a marker reads as a warning or an error.
const CLOSE_TO_WARNING: f64 = 0.07;
/// Where a hover step still shows. Near black and white it turns back, and by
/// more, because small steps there are invisible.
const HOVER_LIGHTNESS: std::ops::RangeInclusive<f64> = 0.15..=1.0;
const HOVER_TURN: f64 = 0.2;
const LIGHTNESS_STEP: f64 = 0.0025;
const CHROMA_STEP: f64 = 0.002;

/// Resolve `accent` (a preset name or `#rrggbb`) for all three themes.
pub fn resolve_accent_colors(
    accent: &str,
    background: BackgroundChoice,
) -> Result<AccentPalettes, SettingsError> {
    let accent = parse_accent(accent)?;
    let [light, dark, night_quickthorn] = &PALETTES;
    Ok(AccentPalettes {
        light: resolve(light, background, &accent),
        dark: resolve(dark, background, &accent),
        night_quickthorn: resolve(night_quickthorn, background, &accent),
    })
}

/// `accent` has passed [`parse_accent`].
fn resolve(theme: &Theme, background: BackgroundChoice, accent: &str) -> AccentRoles {
    let soft = background == BackgroundChoice::Soft;
    let palette = if soft { &theme.soft } else { &theme.standard };
    let preset = PRESETS.iter().find(|(name, ..)| *name == accent);
    let custom = from_hex(accent);

    let (colors, adjustment) = match (preset, custom) {
        (Some(&(_, chroma, hue)), _) => (
            derive(theme, soft, |role| {
                // A preset borrows Brass's lightness for the same role.
                [role(&theme.standard.brass)[0], chroma, hue]
            }),
            AccentAdjustment::None,
        ),
        (None, Some(custom)) => {
            let colors = derive(theme, soft, |_| custom);
            let adjustment = if to_hex(colors.accent) == accent {
                AccentAdjustment::None
            } else if theme.is_light {
                AccentAdjustment::Darker
            } else {
                AccentAdjustment::Lighter
            };
            (colors, adjustment)
        }
        // Brass, the only other value `parse_accent` lets through.
        (None, None) => (palette.brass, AccentAdjustment::None),
    };

    let markers = [colors.accent, colors.edge, colors.outline];
    let near = |targets: &[Oklch], limit: f64| {
        markers
            .iter()
            .any(|marker| targets.iter().any(|t| distance(*marker, *t) < limit))
    };
    AccentRoles {
        accent: to_hex(colors.accent),
        accent_hover: to_hex(colors.hover),
        accent_ink: to_hex(colors.ink),
        accent_edge: to_hex(colors.edge),
        cursor_outline: to_hex(colors.outline),
        cursor_bg: to_hex(colors.cursor_bg),
        adjustment,
        close_to_selection: near(&palette.selection, CLOSE_TO_SELECTION),
        // Brass is the notice color by design.
        close_to_warning: accent != "brass" && near(&palette.warnings, CLOSE_TO_WARNING),
    }
}

/// Every role from a seed color per role.
fn derive(
    theme: &Theme,
    soft: bool,
    seed: impl Fn(fn(&Roles<Oklch>) -> Oklch) -> Oklch,
) -> Roles<Oklch> {
    let palette = if soft { &theme.soft } else { &theme.standard };
    let brass = &theme.standard.brass;
    let surfaces = palette.surfaces;
    let accent_seed = seed(|roles| roles.accent);

    let accent = solve(accent_seed, &surfaces, TEXT_FLOOR, theme.is_light);
    // The same step Standard Brass takes on hover.
    let mut step = brass.hover[0] - brass.accent[0];
    if !HOVER_LIGHTNESS.contains(&(accent[0] + step)) {
        step = -HOVER_TURN * step.signum();
    }
    let hover = solve(
        [accent[0] + step, accent_seed[1], accent_seed[2]],
        &surfaces,
        TEXT_FLOOR,
        theme.is_light,
    );
    let ink = ink_for(brass.ink, accent_seed[2], [accent, hover]);

    // The row's fill moves back toward the base until its text is readable.
    let base = surfaces[0];
    let mut lift = theme.row_lift[usize::from(soft)];
    let cursor_bg = loop {
        let fill = fit([
            base[0] + lift,
            accent_seed[1].min(ROW_CHROMA),
            accent_seed[2],
        ]);
        let readable = palette.text.iter().all(|t| contrast(*t, fill) >= 4.5);
        if readable || lift.abs() < LIGHTNESS_STEP {
            break fill;
        }
        lift -= LIGHTNESS_STEP * lift.signum();
    };

    let edge = solve(
        seed(|roles| roles.edge),
        &surfaces,
        EDGE_FLOOR,
        theme.is_light,
    );
    let outline_backgrounds = [surfaces[0], surfaces[1], surfaces[2], cursor_bg];
    let outline = solve(
        seed(|roles| roles.outline),
        &outline_backgrounds,
        EDGE_FLOOR,
        theme.is_light,
    );
    Roles {
        accent,
        hover,
        ink,
        edge,
        outline,
        cursor_bg,
    }
}

/// Text for an accent fill: the theme's own ink when it is readable on both
/// fills, else white or black, whichever is.
fn ink_for(theme_ink: Oklch, hue: f64, fills: [Oklch; 2]) -> Oklch {
    let own = fit([theme_ink[0], theme_ink[1], hue]);
    let worst = |ink: Oklch| contrast(ink, fills[0]).min(contrast(ink, fills[1]));
    if worst(own) >= 4.5 {
        return own;
    }
    let white = [1.0, 0.0, hue];
    let black = [0.0, 0.0, hue];
    if worst(white) >= worst(black) {
        white
    } else {
        black
    }
}

/// Move lightness away from the backgrounds until `floor` is met on all.
fn solve(seed: Oklch, backgrounds: &[Oklch], floor: f64, is_light: bool) -> Oklch {
    let step = if is_light {
        -LIGHTNESS_STEP
    } else {
        LIGHTNESS_STEP
    };
    let mut color = fit(seed);
    while backgrounds.iter().any(|b| contrast(color, *b) < floor) {
        let lightness = color[0] + step;
        if !(0.0..=1.0).contains(&lightness) {
            break;
        }
        color = fit([lightness, seed[1], seed[2]]);
    }
    color
}

/// OKLCH to linear sRGB (Björn Ottosson's matrices).
fn linear_rgb([l, c, h]: Oklch) -> [f64; 3] {
    let (sin, cos) = h.to_radians().sin_cos();
    let (a, b) = (c * cos, c * sin);
    let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let short = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
    [
        4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
        -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
        -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701 * short,
    ]
}

/// Reduce chroma until the color exists in sRGB.
fn fit([l, c, h]: Oklch) -> Oklch {
    let mut chroma = c;
    while chroma > 0.0
        && !linear_rgb([l, chroma, h])
            .iter()
            .all(|x| (-0.0005..=1.0005).contains(x))
    {
        chroma -= CHROMA_STEP;
    }
    [l, chroma.max(0.0), h]
}

/// The 8-bit sRGB color a frontend draws.
fn to_bytes(color: Oklch) -> [u8; 3] {
    linear_rgb(color).map(|x| {
        let x = x.clamp(0.0, 1.0);
        let encoded = if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        };
        // In `0.0..=255.0` after the clamp above.
        (encoded * 255.0).round() as u8
    })
}

fn to_hex(color: Oklch) -> String {
    let [r, g, b] = to_bytes(color);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn decode(byte: u8) -> f64 {
    let v = f64::from(byte) / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// `#rrggbb` to OKLCH; `None` for anything else.
fn from_hex(hex: &str) -> Option<Oklch> {
    let value = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes().map(decode);
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
    let b = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
    Some([
        0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s,
        a.hypot(b),
        b.atan2(a).to_degrees().rem_euclid(360.0),
    ])
}

/// WCAG contrast of the two colors as drawn, rounded to 8 bits.
fn contrast(a: Oklch, b: Oklch) -> f64 {
    let luminance = |color| {
        let [r, g, b] = to_bytes(color).map(decode);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Perceptual distance in OKLab.
fn distance(a: Oklch, b: Oklch) -> f64 {
    let lab = |[l, c, h]: Oklch| {
        let (sin, cos) = h.to_radians().sin_cos();
        [l, c * cos, c * sin]
    };
    lab(a)
        .iter()
        .zip(lab(b))
        .map(|(x, y)| (x - y).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::collections::HashMap;

    use super::*;

    const TOKENS: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/quickthorn-desktop/frontend/src/styles/tokens.css"
    ));

    /// Declarations of the first block whose selector starts with `selector`.
    fn declarations(selector: &str) -> HashMap<String, String> {
        let start = TOKENS
            .find(selector)
            .unwrap_or_else(|| panic!("tokens.css has no {selector}"));
        let open = start + TOKENS[start..].find('{').unwrap();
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

    /// A role as `tokens.css` declares it, `var()` followed.
    fn token(roles: &HashMap<String, String>, role: &str) -> Oklch {
        let mut value = roles
            .get(role)
            .unwrap_or_else(|| panic!("no --{role}"))
            .as_str();
        while let Some(name) = value.strip_prefix("var(--") {
            value = roles[name.trim_end_matches(')')].as_str();
        }
        let inner = value.strip_prefix("oklch(").unwrap().trim_end_matches(')');
        let mut parts = inner.split_whitespace().map(|p| p.parse::<f64>().unwrap());
        [
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        ]
    }

    #[test]
    fn the_palette_table_matches_tokens_css() {
        for (theme, id) in PALETTES.iter().zip(["light", "dark", "night-quickthorn"]) {
            for (palette, soft) in [(&theme.standard, false), (&theme.soft, true)] {
                let mut roles = declarations(":root {");
                if id != "dark" {
                    roles.extend(declarations(&format!(":root[data-theme=\"{id}\"]")));
                }
                if soft {
                    // A Soft block must declare each role itself.
                    let block = declarations(&format!(
                        ":root[data-theme=\"{id}\"][data-background=\"soft\"]"
                    ));
                    roles.retain(|role, _| block.contains_key(role));
                    roles.extend(block);
                }
                let brass = &palette.brass;
                let entries = [
                    ("surface-base", palette.surfaces[0]),
                    ("surface-raised", palette.surfaces[1]),
                    ("surface-sunken", palette.surfaces[2]),
                    ("text-primary", palette.text[0]),
                    ("text-secondary", palette.text[1]),
                    ("selection-bg", palette.selection[0]),
                    ("action-fill", palette.selection[1]),
                    ("danger", palette.warnings[0]),
                    ("attention", palette.warnings[1]),
                    ("notice", palette.warnings[2]),
                    ("accent", brass.accent),
                    ("accent-hover", brass.hover),
                    ("accent-ink", brass.ink),
                    ("accent-edge", brass.edge),
                    ("cursor-outline", brass.outline),
                    ("cursor-bg", brass.cursor_bg),
                ];
                for (role, ours) in entries {
                    assert_eq!(ours, token(&roles, role), "{id} soft={soft} --{role}");
                }
            }
        }
    }
}
