use std::sync::OnceLock;

use quickthorn_api::{AccentPalettes, BackgroundChoice, FileColorSlot, ThemeChoice};
use ratatui::style::{Color, Modifier, Style};

const DESKTOP_TOKENS_CSS: &str =
    include_str!("../../quickthorn-desktop/frontend/src/styles/tokens.css");

pub(crate) const FILE_COLOR_SLOTS: [(FileColorSlot, &str, Color); 9] = [
    (FileColorSlot::Red, "red", Color::Red),
    (FileColorSlot::Orange, "orange", Color::LightRed),
    (FileColorSlot::Yellow, "yellow", Color::Yellow),
    (FileColorSlot::Green, "green", Color::Green),
    (FileColorSlot::Teal, "teal", Color::Cyan),
    (FileColorSlot::Blue, "blue", Color::Blue),
    (FileColorSlot::Purple, "purple", Color::Magenta),
    (FileColorSlot::Pink, "pink", Color::LightMagenta),
    (FileColorSlot::Muted, "muted", Color::DarkGray),
];

fn desktop_slot_palette(selector: &str) -> [Option<Color>; 9] {
    let block = DESKTOP_TOKENS_CSS
        .find(selector)
        .and_then(|start| DESKTOP_TOKENS_CSS[start..].split_once('{'))
        .and_then(|(_, rest)| rest.split_once('}'))
        .map_or("", |(block, _)| block);
    FILE_COLOR_SLOTS.map(|(_, name, _)| {
        let declaration = format!("--file-color-{name}: oklch(");
        let value = block
            .lines()
            .find_map(|line| line.trim().strip_prefix(&declaration)?.strip_suffix(");"))?;
        let mut parts = value.split_whitespace();
        let lightness = parts.next()?.parse().ok()?;
        let chroma = parts.next()?.parse().ok()?;
        let hue = parts.next()?.parse().ok()?;
        Some(oklch_to_rgb(lightness, chroma, hue))
    })
}

fn oklch_to_rgb(l: f64, c: f64, hue: f64) -> Color {
    let (sin, cos) = hue.to_radians().sin_cos();
    let a = c * cos;
    let b = c * sin;
    let ll = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
    let mm = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
    let ss = (l - 0.0894841775 * a - 1.2914855480 * b).powi(3);
    let srgb = |channel: f64| {
        let x = channel.clamp(0.0, 1.0);
        let encoded = if x <= 0.0031308 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        };
        (encoded * 255.0).round() as u8
    };
    Color::Rgb(
        srgb(4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss),
        srgb(-1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss),
        srgb(-0.0041960863 * ll - 0.7034186147 * mm + 1.7076147010 * ss),
    )
}

/// Did the terminal advertise 24-bit colour? The `COLORTERM` convention
/// (`truecolor` / `24bit`) is the only widely honoured signal; absent or
/// anything else means "assume not" — the named-colour mapping below renders
/// correctly everywhere, RGB sequences do not.
fn truecolor_advertised() -> bool {
    std::env::var("COLORTERM").is_ok_and(|value| {
        let value = value.to_ascii_lowercase();
        value.contains("truecolor") || value.contains("24bit")
    })
}

/// A named accent other than Brass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NamedAccent {
    Teal,
    Green,
    Violet,
    Pink,
    Graphite,
}

impl NamedAccent {
    /// The nearest named terminal color that stays readable on the theme's
    /// background and apart from its inactive border. Daylight's is white,
    /// the others' black.
    fn terminal_color(self, theme: ThemeChoice) -> Color {
        let on_white = theme == ThemeChoice::Light;
        match self {
            Self::Teal => Color::Cyan,
            Self::Green => Color::Green,
            Self::Violet => Color::Magenta,
            Self::Pink if on_white => Color::Magenta,
            Self::Pink => Color::LightMagenta,
            Self::Graphite if on_white => Color::Black,
            Self::Graphite => Color::White,
        }
    }
}

/// The chosen accent, with the color core resolved for the theme. The color is
/// absent for System and in settings from before accents.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum ThemeAccent {
    /// Each theme keeps its own color.
    #[default]
    Brass,
    Named(NamedAccent, Option<Color>),
    Custom(Option<Color>),
}

/// The settings that decide how the terminal looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ThemeLook {
    pub theme: ThemeChoice,
    pub background: BackgroundChoice,
    pub accent: ThemeAccent,
}

impl From<ThemeChoice> for ThemeLook {
    fn from(theme: ThemeChoice) -> Self {
        Self {
            theme,
            background: BackgroundChoice::Standard,
            accent: ThemeAccent::Brass,
        }
    }
}

impl ThemeLook {
    /// From the stored choices and the colors core resolved for them.
    pub(crate) fn resolved(
        theme: ThemeChoice,
        background: BackgroundChoice,
        accent: &str,
        colors: Option<&AccentPalettes>,
    ) -> Self {
        let color = colors
            .and_then(|colors| match theme {
                ThemeChoice::System => None,
                ThemeChoice::Light => Some(&colors.light),
                ThemeChoice::Dark => Some(&colors.dark),
                ThemeChoice::NightQuickthorn => Some(&colors.night_quickthorn),
            })
            .and_then(|roles| rgb_from_hex(&roles.accent));
        let named = |name| ThemeAccent::Named(name, color);
        Self {
            theme,
            background,
            accent: match accent {
                "brass" => ThemeAccent::Brass,
                "teal" => named(NamedAccent::Teal),
                "green" => named(NamedAccent::Green),
                "violet" => named(NamedAccent::Violet),
                "pink" => named(NamedAccent::Pink),
                "graphite" => named(NamedAccent::Graphite),
                _ => ThemeAccent::Custom(color),
            },
        }
    }
}

/// `#rrggbb` as a terminal color.
pub(crate) fn rgb_from_hex(hex: &str) -> Option<Color> {
    let value = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some(Color::Rgb(r, g, b))
}

/// The terminal's roles in one Modern palette, converted from `tokens.css`.
/// A test below fails when the two differ.
struct ModernRoles {
    text: Color,           // --text-primary
    base: Color,           // --surface-base
    border: Color,         // --border-subtle
    accent: Color,         // --accent
    muted: Color,          // --text-secondary
    directory: Color,      // --action on Porcelain, else --entry-dir
    symlink: Color,        // --entry-symlink
    selection_text: Color, // --selection-text
    selection_bg: Color,   // --selection-bg
    notice: Color,         // --notice
    danger: Color,         // --danger
    success: Color,        // --syntax-string
    action: Color,         // --action
}

const PORCELAIN: ModernRoles = ModernRoles {
    text: Color::Rgb(35, 41, 51),
    base: Color::Rgb(251, 251, 250),
    border: Color::Rgb(209, 212, 215),
    accent: Color::Rgb(41, 87, 188),
    muted: Color::Rgb(83, 94, 108),
    directory: Color::Rgb(41, 87, 188),
    symlink: Color::Rgb(96, 69, 133),
    selection_text: Color::Rgb(18, 50, 117),
    selection_bg: Color::Rgb(220, 231, 254),
    notice: Color::Rgb(41, 87, 188),
    danger: Color::Rgb(172, 56, 54),
    success: Color::Rgb(27, 85, 44),
    action: Color::Rgb(41, 87, 188),
};

const CARBON: ModernRoles = ModernRoles {
    text: Color::Rgb(241, 238, 232),
    base: Color::Rgb(41, 41, 40),
    border: Color::Rgb(70, 70, 66),
    accent: Color::Rgb(250, 193, 109),
    muted: Color::Rgb(181, 180, 172),
    directory: Color::Rgb(232, 188, 120),
    symlink: Color::Rgb(210, 185, 250),
    selection_text: Color::Rgb(249, 251, 254),
    selection_bg: Color::Rgb(71, 81, 91),
    notice: Color::Rgb(250, 193, 109),
    danger: Color::Rgb(255, 148, 130),
    success: Color::Rgb(149, 208, 150),
    action: Color::Rgb(250, 193, 109),
};

const HARBOR: ModernRoles = ModernRoles {
    text: Color::Rgb(239, 245, 250),
    base: Color::Rgb(39, 53, 66),
    border: Color::Rgb(60, 81, 99),
    accent: Color::Rgb(148, 223, 219),
    muted: Color::Rgb(179, 197, 212),
    directory: Color::Rgb(150, 204, 223),
    symlink: Color::Rgb(141, 225, 175),
    selection_text: Color::Rgb(222, 255, 250),
    selection_bg: Color::Rgb(34, 88, 97),
    notice: Color::Rgb(239, 206, 134),
    danger: Color::Rgb(255, 167, 161),
    success: Color::Rgb(142, 208, 156),
    action: Color::Rgb(148, 223, 219),
};

/// What this terminal can show: (24-bit color, colorless).
pub(crate) fn terminal_capabilities() -> (bool, bool) {
    let monochrome = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
        || std::env::var("TERM").is_ok_and(|value| value == "dumb");
    (truecolor_advertised(), monochrome)
}

/// Terminal-safe styles grouped by meaning rather than by widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TuiTheme {
    pub surface: Style,
    pub border: Style,
    pub active_border: Style,
    /// Work that is running or ended well. It keeps the theme's own color
    /// whatever the accent, so a red accent never looks like a failure.
    pub state: Style,
    pub primary: Style,
    pub muted: Style,
    pub directory: Style,
    pub symlink: Style,
    pub cursor: Style,
    pub selection: Style,
    pub warning: Style,
    pub failure: Style,
    pub success: Style,
    pub progress: Style,
    slot_palette: Option<&'static [Option<Color>; 9]>,
    monochrome: bool,
}

impl TuiTheme {
    pub(crate) fn from_choice(choice: ThemeChoice) -> Self {
        let (truecolor, monochrome) = terminal_capabilities();
        Self::from_capabilities(choice, truecolor, monochrome)
    }

    /// Theme resolution with the terminal's truecolor capability made
    /// explicit, so both branches are testable without touching the
    /// process environment.
    #[cfg(test)]
    pub(crate) fn from_choice_with_truecolor(choice: ThemeChoice, truecolor: bool) -> Self {
        Self::from_capabilities(choice, truecolor, false)
    }

    pub(crate) fn from_capabilities(
        choice: ThemeChoice,
        truecolor: bool,
        monochrome: bool,
    ) -> Self {
        Self::from_look_capabilities(choice.into(), truecolor, monochrome)
    }

    pub(crate) fn from_look_capabilities(
        look: ThemeLook,
        truecolor: bool,
        monochrome: bool,
    ) -> Self {
        let choice = look.theme;
        // System keeps the terminal's own colors, and a colorless terminal
        // draws every choice alike: both take the theme alone.
        let plain = monochrome || choice == ThemeChoice::System;
        let modern = !plain && truecolor && look.background == BackgroundChoice::Modern;
        let mut theme = match choice {
            ThemeChoice::Light if modern => Self::modern(&PORCELAIN),
            ThemeChoice::Dark if modern => Self::modern(&CARBON),
            ThemeChoice::NightQuickthorn if modern => Self::modern(&HARBOR),
            ThemeChoice::System => {
                Self::new(Color::Reset, Color::Reset, Color::DarkGray, Color::Cyan)
            }
            ThemeChoice::Dark => Self::new(Color::White, Color::Black, Color::Gray, Color::Cyan),
            ThemeChoice::Light if truecolor => Self::daylight_refresh(),
            ThemeChoice::Light => {
                Self::new(Color::Black, Color::White, Color::DarkGray, Color::Blue)
            }
            ThemeChoice::NightQuickthorn if truecolor => Self::night_quickthorn_refresh(),
            ThemeChoice::NightQuickthorn => {
                Self::new(Color::Gray, Color::Black, Color::Blue, Color::LightBlue)
            }
        };
        if truecolor && !monochrome {
            static DARK: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            static LIGHT: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            static NIGHT: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            static DARK_MODERN_SLOTS: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            static LIGHT_MODERN_SLOTS: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            static NIGHT_MODERN_SLOTS: OnceLock<[Option<Color>; 9]> = OnceLock::new();
            theme.slot_palette = match choice {
                ThemeChoice::System => None,
                ThemeChoice::Dark if modern => Some(DARK_MODERN_SLOTS.get_or_init(|| {
                    desktop_slot_palette(":root[data-theme=\"dark\"][data-background=\"modern\"]")
                })),
                ThemeChoice::Light if modern => Some(LIGHT_MODERN_SLOTS.get_or_init(|| {
                    desktop_slot_palette(":root[data-theme=\"light\"][data-background=\"modern\"]")
                })),
                ThemeChoice::NightQuickthorn if modern => {
                    Some(NIGHT_MODERN_SLOTS.get_or_init(|| {
                        desktop_slot_palette(
                            ":root[data-theme=\"night-quickthorn\"][data-background=\"modern\"]",
                        )
                    }))
                }
                ThemeChoice::Dark => Some(DARK.get_or_init(|| desktop_slot_palette(":root {"))),
                ThemeChoice::Light => {
                    Some(LIGHT.get_or_init(|| desktop_slot_palette(":root[data-theme=\"light\"]")))
                }
                ThemeChoice::NightQuickthorn => Some(NIGHT.get_or_init(|| {
                    desktop_slot_palette(":root[data-theme=\"night-quickthorn\"]")
                })),
            };
        }
        // Only the active pane border and cursor marker follow the accent.
        let accent = match look.accent {
            _ if plain => None,
            ThemeAccent::Brass => None,
            ThemeAccent::Named(_, color) if truecolor => color,
            ThemeAccent::Named(name, _) => Some(name.terminal_color(choice)),
            ThemeAccent::Custom(color) => color.filter(|_| truecolor),
        };
        if let Some(color) = accent {
            theme.active_border = theme.active_border.fg(color);
        }
        theme.monochrome = monochrome;
        theme
    }

    /// A Modern palette, with its roles mapped as the Standard ones are.
    fn modern(roles: &ModernRoles) -> Self {
        let base = Style::default().fg(roles.text).bg(roles.base);
        let strong = |color| base.fg(color).add_modifier(Modifier::BOLD);
        Self {
            surface: base,
            border: base.fg(roles.border),
            active_border: strong(roles.accent),
            state: strong(roles.accent),
            primary: base,
            muted: base.fg(roles.muted),
            directory: strong(roles.directory),
            symlink: base.fg(roles.symlink),
            cursor: base.add_modifier(Modifier::REVERSED),
            selection: strong(roles.selection_text).bg(roles.selection_bg),
            warning: strong(roles.notice),
            failure: strong(roles.danger),
            success: base.fg(roles.success),
            progress: base.fg(roles.action),
            slot_palette: None,
            monochrome: false,
        }
    }

    pub(crate) fn file_color(&self, slot: FileColorSlot) -> Option<Color> {
        if self.monochrome {
            return None;
        }
        let index = FILE_COLOR_SLOTS
            .iter()
            .position(|(value, _, _)| *value == slot)?;
        self.slot_palette
            .and_then(|palette| palette[index])
            .or(Some(FILE_COLOR_SLOTS[index].2))
    }

    /// Daylight's finalized desktop roles, converted to sRGB. Independent
    /// conversion assertions below guard this terminal-owned RGB mapping.
    fn daylight_refresh() -> Self {
        let base = Style::default()
            .fg(Color::Rgb(33, 41, 59))
            .bg(Color::Rgb(254, 254, 254));
        Self {
            surface: base,
            border: base.fg(Color::Rgb(219, 225, 231)),
            active_border: base.fg(Color::Rgb(170, 93, 0)).add_modifier(Modifier::BOLD),
            state: base.fg(Color::Rgb(170, 93, 0)).add_modifier(Modifier::BOLD),
            primary: base,
            muted: base.fg(Color::Rgb(49, 54, 69)),
            directory: base
                // Directory names are text; the desktop's folder-icon blue
                // misses the text contrast floor on Daylight. Action blue
                // preserves the meaning and clears that floor.
                .fg(Color::Rgb(0, 93, 219))
                .add_modifier(Modifier::BOLD),
            symlink: base.fg(Color::Rgb(0, 111, 111)),
            cursor: base.add_modifier(Modifier::REVERSED),
            selection: base
                .fg(Color::Rgb(245, 247, 253))
                .bg(Color::Rgb(5, 106, 221))
                .add_modifier(Modifier::BOLD),
            warning: base
                // Brass text, rather than the lighter nontext cursor outline.
                .fg(Color::Rgb(170, 93, 0))
                .add_modifier(Modifier::BOLD),
            failure: base
                .fg(Color::Rgb(209, 50, 71))
                .add_modifier(Modifier::BOLD),
            // Desktop has no success token; reuse its readable green text role.
            success: base.fg(Color::Rgb(35, 98, 40)), // --syntax-string
            progress: base.fg(Color::Rgb(0, 93, 219)),
            slot_palette: None,
            monochrome: false,
        }
    }

    /// Night Quickthorn on a truecolor terminal: the identity's own navy/brass
    /// values, converted from the desktop's finalized workspace-refresh
    /// OKLCH tokens (`apps/quickthorn-desktop/frontend/src/styles/tokens.css`,
    /// `:root[data-theme="night-quickthorn"]`; see `design/workspace-refresh/
    /// VISUAL-CONTRACT.md`) to sRGB. Only reached when the terminal
    /// advertised 24-bit colour — everything else keeps the named-colour
    /// mapping in `from_choice_with_truecolor`, so no terminal is ever sent
    /// RGB sequences it did not claim to support.
    ///
    /// `progress` is `--action` (blue), not `--accent` (brass): the desktop
    /// draws progress fills in `--action` (`base.css`
    /// `.activity-row__bar`), so this role follows it rather than the
    /// active-pane accent.
    fn night_quickthorn_refresh() -> Self {
        let base = Style::default()
            .fg(Color::Rgb(240, 243, 246)) // --text-primary
            .bg(Color::Rgb(11, 22, 32)); // --surface-base
        let accent = Color::Rgb(191, 146, 48); // --accent (brass)
        let action = Color::Rgb(60, 127, 235); // --action (blue)
        Self {
            surface: base,
            border: base.fg(Color::Rgb(34, 43, 53)), // --border-subtle
            active_border: base.fg(accent).add_modifier(Modifier::BOLD),
            state: base.fg(accent).add_modifier(Modifier::BOLD),
            primary: base,
            muted: base.fg(Color::Rgb(131, 135, 140)), // --text-secondary
            directory: base
                .fg(Color::Rgb(54, 137, 239))
                .add_modifier(Modifier::BOLD), // --entry-dir
            symlink: base.fg(Color::Rgb(122, 215, 209)), // --entry-symlink
            cursor: base.add_modifier(Modifier::REVERSED),
            selection: base
                .fg(Color::Rgb(246, 245, 247)) // --selection-text
                .bg(Color::Rgb(14, 73, 184)) // --selection-bg
                .add_modifier(Modifier::BOLD),
            warning: base
                .fg(Color::Rgb(188, 123, 32))
                .add_modifier(Modifier::BOLD), // --cursor-outline amber
            failure: base
                .fg(Color::Rgb(236, 67, 65))
                .add_modifier(Modifier::BOLD), // --danger
            success: base.fg(Color::Rgb(142, 208, 156)), // --syntax-string green
            progress: base.fg(action),
            slot_palette: None,
            monochrome: false,
        }
    }

    fn new(foreground: Color, background: Color, border: Color, accent: Color) -> Self {
        let base = Style::default().fg(foreground).bg(background);
        Self {
            surface: base,
            border: base.fg(border),
            active_border: base.fg(accent).add_modifier(Modifier::BOLD),
            state: base.fg(accent).add_modifier(Modifier::BOLD),
            primary: base,
            muted: base.fg(border),
            directory: base.fg(accent).add_modifier(Modifier::BOLD),
            symlink: base.fg(Color::Magenta),
            cursor: base.add_modifier(Modifier::REVERSED),
            selection: base
                .fg(Color::White)
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD),
            warning: base.fg(Color::Yellow).add_modifier(Modifier::BOLD),
            failure: base.fg(Color::Red).add_modifier(Modifier::BOLD),
            success: base.fg(Color::Green),
            progress: base.fg(Color::Cyan),
            slot_palette: None,
            monochrome: false,
        }
    }

    /// Map a core syntax span kind onto a terminal-safe semantic role.
    pub(crate) fn syntax_style(&self, kind: quickthorn_api::ViewSyntaxKind) -> Style {
        if self.monochrome {
            return self.primary;
        }
        match kind {
            quickthorn_api::ViewSyntaxKind::Keyword => self.progress,
            quickthorn_api::ViewSyntaxKind::Comment => self.muted,
            quickthorn_api::ViewSyntaxKind::String => self.success,
            quickthorn_api::ViewSyntaxKind::Number => self.warning,
            quickthorn_api::ViewSyntaxKind::Key => self.symlink,
            quickthorn_api::ViewSyntaxKind::Type => self.directory,
            quickthorn_api::ViewSyntaxKind::Operator => {
                self.failure.remove_modifier(Modifier::BOLD)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use quickthorn_api::{BackgroundChoice, ThemeChoice};
    use ratatui::style::{Color, Modifier, Style};

    use super::{ThemeLook, TuiTheme};

    /// The token source of truth (task 3.4): read at test time so the
    /// equivalence check below derives its expectations from the desktop's
    /// finalized tokens rather than a second, hand-copied set of numbers.
    use super::DESKTOP_TOKENS_CSS;

    /// Extract the `{ ... }` body following the first occurrence of
    /// `selector` in `css` (brace-depth aware), mirroring `extractBlock` in
    /// `apps/quickthorn-desktop/frontend/scripts/check-contrast.mjs`.
    fn extract_block<'a>(css: &'a str, selector: &str) -> &'a str {
        let start = css
            .find(selector)
            .unwrap_or_else(|| panic!("selector not found: {selector}"));
        let open = css[start..]
            .find('{')
            .map(|offset| start + offset)
            .unwrap_or_else(|| panic!("no opening brace for selector: {selector}"));
        let bytes = css.as_bytes();
        let mut depth = 1i32;
        let mut i = open + 1;
        while i < bytes.len() && depth > 0 {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        &css[open + 1..i - 1]
    }

    /// Strip `/* ... */` comments. Explanatory prose inside `tokens.css`
    /// comments routinely contains its own `:` and `;` characters (e.g.
    /// "Not pictured (no hovered row in the reference): re-picked…"), which
    /// would otherwise get parsed as bogus declarations by the naive
    /// `split(';')` below — `check-contrast.mjs` avoids this by matching
    /// only literal `--role:` runs; this mirrors that by removing comments
    /// first instead.
    fn strip_css_comments(css: &str) -> String {
        let mut out = String::with_capacity(css.len());
        let mut rest = css;
        while let Some(start) = rest.find("/*") {
            out.push_str(&rest[..start]);
            match rest[start + 2..].find("*/") {
                Some(end) => rest = &rest[start + 2 + end + 2..],
                None => {
                    rest = "";
                    break;
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Parse `--role: value;` declarations out of a block body (raw values,
    /// `var(...)` left unresolved), mirroring `parseDeclarations` in
    /// `check-contrast.mjs`.
    fn parse_declarations(body: &str) -> HashMap<String, String> {
        let body = strip_css_comments(body);
        let mut out = HashMap::new();
        for decl in body.split(';') {
            let Some((key, value)) = decl.split_once(':') else {
                continue;
            };
            let key = key.trim();
            if let Some(role) = key.strip_prefix("--") {
                out.insert(role.to_string(), value.trim().to_string());
            }
        }
        out
    }

    /// Resolve one level of `var(--x)`, checking the theme's own block
    /// first and falling back to the base `:root` block — exactly how the
    /// cascade resolves a role a theme doesn't re-pick, and exactly what
    /// `resolveVars` in `check-contrast.mjs` does.
    fn resolve_role(
        role: &str,
        own: &HashMap<String, String>,
        base: &HashMap<String, String>,
    ) -> String {
        let raw = own
            .get(role)
            .or_else(|| base.get(role))
            .unwrap_or_else(|| panic!("role not found: --{role}"));
        if let Some(inner) = raw.strip_prefix("var(--").and_then(|s| s.strip_suffix(')')) {
            return own
                .get(inner)
                .or_else(|| base.get(inner))
                .unwrap_or_else(|| panic!("unresolved var(--{inner}) referenced by --{role}"))
                .clone();
        }
        raw.clone()
    }

    /// Parse an `oklch(L C H)` declaration (ignores an optional `/ alpha`).
    fn parse_oklch(value: &str) -> (f64, f64, f64) {
        let inner = value
            .strip_prefix("oklch(")
            .and_then(|s| s.split(')').next())
            .unwrap_or_else(|| panic!("not an oklch() color: {value}"));
        let main = inner.split('/').next().unwrap().trim();
        let mut parts = main.split_whitespace().map(|p| {
            p.parse::<f64>()
                .unwrap_or_else(|_| panic!("bad oklch component {p:?} in {value:?}"))
        });
        let (l, c, h) = (
            parts.next().expect("missing L"),
            parts.next().expect("missing C"),
            parts.next().expect("missing H"),
        );
        (l, c, h)
    }

    /// OKLCH -> gamma sRGB 0-255, via OKLab (Björn Ottosson's published
    /// matrices — copied from `check-contrast.mjs` / `visualDiff.ts`). Test
    /// only: no new crate dependency.
    fn oklch_to_srgb8(l: f64, c: f64, h: f64) -> (u8, u8, u8) {
        let hr = h.to_radians();
        let a = c * hr.cos();
        let b = c * hr.sin();

        let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

        let ll = l_.powi(3);
        let mm = m_.powi(3);
        let ss = s_.powi(3);

        let linear = [
            4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss,
            -1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss,
            -0.0041960863 * ll - 0.7034186147 * mm + 1.7076147010 * ss,
        ];
        let channels: Vec<u8> = linear
            .iter()
            .map(|&value| {
                let clamped = value.clamp(0.0, 1.0);
                let srgb = if clamped <= 0.0031308 {
                    12.92 * clamped
                } else {
                    1.055 * clamped.powf(1.0 / 2.4) - 0.055
                };
                (srgb * 255.0).round() as u8
            })
            .collect();
        (channels[0], channels[1], channels[2])
    }

    /// The finalized `night-quickthorn` desktop role, converted to 8-bit sRGB.
    fn night_quickthorn_role_srgb(role: &str) -> (u8, u8, u8) {
        desktop_role_srgb("night-quickthorn", role)
    }

    fn desktop_role_srgb(theme: &str, role: &str) -> (u8, u8, u8) {
        let base = parse_declarations(extract_block(DESKTOP_TOKENS_CSS, ":root {"));
        let night = parse_declarations(extract_block(
            DESKTOP_TOKENS_CSS,
            &format!(":root[data-theme=\"{theme}\"]"),
        ));
        let raw = resolve_role(role, &night, &base);
        let (l, c, h) = parse_oklch(&raw);
        oklch_to_srgb8(l, c, h)
    }

    fn assert_rgb_within_1(actual: Option<Color>, expected: (u8, u8, u8), label: &str) {
        match actual {
            Some(Color::Rgb(r, g, b)) => {
                let close = |a: u8, b: u8| (i16::from(a) - i16::from(b)).abs() <= 1;
                assert!(
                    close(r, expected.0) && close(g, expected.1) && close(b, expected.2),
                    "{label}: got Rgb({r}, {g}, {b}), expected {expected:?} within +/-1 per channel"
                );
            }
            other => panic!("{label}: expected Some(Color::Rgb(..)), got {other:?}"),
        }
    }

    #[test]
    fn file_color_slots_match_every_explicit_desktop_theme() {
        for (choice, name) in [
            (ThemeChoice::Dark, "dark"),
            (ThemeChoice::Light, "light"),
            (ThemeChoice::NightQuickthorn, "night-quickthorn"),
        ] {
            let theme = TuiTheme::from_choice_with_truecolor(choice, true);
            for (slot, suffix, named) in super::FILE_COLOR_SLOTS {
                let role = format!("file-color-{suffix}");
                let expected = if choice == ThemeChoice::Dark {
                    let base = parse_declarations(extract_block(DESKTOP_TOKENS_CSS, ":root {"));
                    let (l, c, h) = parse_oklch(&base[&role]);
                    oklch_to_srgb8(l, c, h)
                } else {
                    desktop_role_srgb(name, &role)
                };
                assert_rgb_within_1(theme.file_color(slot), expected, &role);
                assert_eq!(
                    TuiTheme::from_choice_with_truecolor(choice, false).file_color(slot),
                    Some(named)
                );
            }
        }
    }

    /// Checked mapping (task 3.4): every `night-quickthorn` truecolor role must
    /// equal the finalized desktop token it derives from, converted
    /// independently at test time — not a second copy of the numbers in
    /// `night_quickthorn_refresh()`.
    #[test]
    fn workspace_themes_daylight_mapping_contrast_and_portable_fallback() {
        let daylight = TuiTheme::from_choice_with_truecolor(ThemeChoice::Light, true);
        for (style, role) in [
            (daylight.primary, "text-primary"),
            (daylight.muted, "text-secondary"),
            (daylight.active_border, "accent"),
            (daylight.directory, "action"),
            (daylight.symlink, "entry-symlink"),
            (daylight.selection, "selection-text"),
            (daylight.warning, "accent"),
            (daylight.failure, "danger"),
            (daylight.progress, "action"),
            (daylight.success, "syntax-string"),
            (daylight.border, "border-subtle"),
        ] {
            assert_rgb_within_1(style.fg, desktop_role_srgb("light", role), role);
        }
        assert_rgb_within_1(
            daylight.surface.bg,
            desktop_role_srgb("light", "surface-base"),
            "Daylight base",
        );
        assert_rgb_within_1(
            daylight.selection.bg,
            desktop_role_srgb("light", "selection-bg"),
            "Daylight selection",
        );
        fn luminance(color: Color) -> f64 {
            let Color::Rgb(r, g, b) = color else {
                panic!("controlled RGB required")
            };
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
        for theme in [
            daylight,
            TuiTheme::from_choice_with_truecolor(ThemeChoice::NightQuickthorn, true),
        ] {
            for style in [
                theme.primary,
                theme.muted,
                theme.selection,
                theme.active_border,
                theme.directory,
                theme.symlink,
                theme.warning,
                theme.failure,
                theme.progress,
                theme.success,
            ] {
                let fg = luminance(style.fg.expect("foreground"));
                let bg = luminance(style.bg.expect("background"));
                let contrast = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
                assert!(
                    contrast >= 4.5,
                    "readable name/metadata/marker: {style:?}, contrast {contrast}"
                );
                assert!(!style.add_modifier.contains(Modifier::DIM));
            }
        }
        for choice in [
            ThemeChoice::System,
            ThemeChoice::Dark,
            ThemeChoice::Light,
            ThemeChoice::NightQuickthorn,
        ] {
            let theme = TuiTheme::from_choice_with_truecolor(choice, false);
            for style in [
                theme.surface,
                theme.border,
                theme.active_border,
                theme.primary,
                theme.muted,
                theme.directory,
                theme.symlink,
                theme.cursor,
                theme.selection,
                theme.warning,
                theme.failure,
                theme.success,
                theme.progress,
            ] {
                assert!(!matches!(style.fg, Some(Color::Rgb(..))));
                assert!(!matches!(style.bg, Some(Color::Rgb(..))));
            }
            assert!(
                !theme.muted.add_modifier.contains(Modifier::DIM),
                "essential muted text must not be dimmed twice"
            );
            assert_ne!(
                theme.selection.bg, theme.surface.bg,
                "named selection has its own fill"
            );
            assert!(theme.selection.add_modifier.contains(Modifier::BOLD));
            if choice == ThemeChoice::System {
                assert_eq!(theme.surface.fg, Some(Color::Reset));
                assert_eq!(theme.surface.bg, Some(Color::Reset));
            }
        }
    }

    #[test]
    fn night_quickthorn_truecolor_roles_equal_the_desktop_tokens() {
        let theme = TuiTheme::from_choice_with_truecolor(ThemeChoice::NightQuickthorn, true);

        assert_rgb_within_1(
            theme.surface.fg,
            night_quickthorn_role_srgb("text-primary"),
            "surface fg (--text-primary)",
        );
        assert_rgb_within_1(
            theme.surface.bg,
            night_quickthorn_role_srgb("surface-base"),
            "surface bg (--surface-base)",
        );
        assert_rgb_within_1(
            theme.border.fg,
            night_quickthorn_role_srgb("border-subtle"),
            "border fg (--border-subtle)",
        );
        assert_rgb_within_1(
            theme.active_border.fg,
            night_quickthorn_role_srgb("accent"),
            "active_border fg (--accent)",
        );
        assert_rgb_within_1(
            theme.muted.fg,
            night_quickthorn_role_srgb("text-secondary"),
            "muted fg (--text-secondary)",
        );
        assert_rgb_within_1(
            theme.directory.fg,
            night_quickthorn_role_srgb("entry-dir"),
            "directory fg (--entry-dir)",
        );
        assert_rgb_within_1(
            theme.symlink.fg,
            night_quickthorn_role_srgb("entry-symlink"),
            "symlink fg (--entry-symlink)",
        );
        assert_rgb_within_1(
            theme.selection.fg,
            night_quickthorn_role_srgb("selection-text"),
            "selection fg (--selection-text)",
        );
        assert_rgb_within_1(
            theme.selection.bg,
            night_quickthorn_role_srgb("selection-bg"),
            "selection bg (--selection-bg)",
        );
        assert_rgb_within_1(
            theme.warning.fg,
            night_quickthorn_role_srgb("cursor-outline"),
            "warning fg (--cursor-outline)",
        );
        assert_rgb_within_1(
            theme.failure.fg,
            night_quickthorn_role_srgb("danger"),
            "failure fg (--danger)",
        );
        assert_rgb_within_1(
            theme.progress.fg,
            night_quickthorn_role_srgb("action"),
            "progress fg (--action)",
        );
        assert_rgb_within_1(
            theme.success.fg,
            night_quickthorn_role_srgb("syntax-string"),
            "success fg (--syntax-string green, desktop has no success role)",
        );
    }

    #[test]
    fn night_quickthorn_renders_identity_rgb_only_on_truecolor_terminals() {
        // Truecolor advertised: the refreshed navy/brass identity, derived
        // from the finalized desktop tokens (VISUAL-CONTRACT.md).
        let refreshed = TuiTheme::from_choice_with_truecolor(ThemeChoice::NightQuickthorn, true);
        let (r, g, b) = night_quickthorn_role_srgb("surface-base");
        assert_eq!(
            refreshed.surface.bg,
            Some(Color::Rgb(r, g, b)),
            "navy surface"
        );
        let (r, g, b) = night_quickthorn_role_srgb("accent");
        assert_eq!(
            refreshed.active_border.fg,
            Some(Color::Rgb(r, g, b)),
            "brass accent"
        );
        let (r, g, b) = night_quickthorn_role_srgb("entry-dir");
        assert_eq!(
            refreshed.directory.fg,
            Some(Color::Rgb(r, g, b)),
            "sky directories"
        );
        assert!(refreshed.cursor.add_modifier.contains(Modifier::REVERSED));

        // Without truecolor, surface and border colors retain their named
        // mapping; readable muted text and selection fill are checked above.
        let fallback = TuiTheme::from_choice_with_truecolor(ThemeChoice::NightQuickthorn, false);
        assert_eq!(fallback.surface.fg, Some(Color::Gray));
        assert_eq!(fallback.surface.bg, Some(Color::Black));
        assert_eq!(fallback.border.fg, Some(Color::Blue));
        assert_eq!(fallback.active_border.fg, Some(Color::LightBlue));

        // System is terminal-owned. Dark uses RGB only for file colour slots.
        assert_eq!(
            TuiTheme::from_choice_with_truecolor(ThemeChoice::System, true),
            TuiTheme::from_choice_with_truecolor(ThemeChoice::System, false),
        );
    }

    #[test]
    fn tui_theme_maps_every_wire_choice_to_semantic_roles() {
        let system = TuiTheme::from_choice(ThemeChoice::System);
        assert_eq!(system.surface.fg, Some(Color::Reset));
        assert_eq!(system.surface.bg, Some(Color::Reset));

        for choice in [
            ThemeChoice::Dark,
            ThemeChoice::Light,
            ThemeChoice::NightQuickthorn,
        ] {
            let theme = TuiTheme::from_choice(choice);
            assert_ne!(theme.surface.fg, Some(Color::Reset));
            assert_ne!(theme.surface.bg, Some(Color::Reset));
            assert_ne!(theme.primary, theme.muted);
            assert_ne!(theme.directory, theme.selection);
            assert_ne!(theme.warning, theme.failure);
            assert_ne!(theme.success, theme.progress);
            assert!(theme.cursor.add_modifier.contains(Modifier::REVERSED));
            assert!(theme.selection.add_modifier.contains(Modifier::BOLD));
        }
    }

    const THEMES: [(ThemeChoice, &str); 3] = [
        (ThemeChoice::Light, "light"),
        (ThemeChoice::Dark, "dark"),
        (ThemeChoice::NightQuickthorn, "night-quickthorn"),
    ];
    const ALL_THEMES: [ThemeChoice; 4] = [
        ThemeChoice::System,
        ThemeChoice::Dark,
        ThemeChoice::Light,
        ThemeChoice::NightQuickthorn,
    ];
    const BACKGROUNDS: [BackgroundChoice; 2] =
        [BackgroundChoice::Standard, BackgroundChoice::Modern];
    const CUSTOM: &str = "#2a9d8f";

    /// The look for stored choices, with colors resolved by core.
    fn look(theme: ThemeChoice, background: BackgroundChoice, accent: &str) -> ThemeLook {
        let colors = quickthorn_core::resolve_accent_colors(accent, background).expect("accent");
        ThemeLook::resolved(theme, background, accent, Some(&colors))
    }

    fn accents() -> impl Iterator<Item = &'static str> {
        quickthorn_core::ACCENT_PRESETS.into_iter().chain([CUSTOM])
    }

    fn styles(theme: &TuiTheme) -> [Style; 14] {
        [
            theme.surface,
            theme.border,
            theme.active_border,
            theme.state,
            theme.primary,
            theme.muted,
            theme.directory,
            theme.symlink,
            theme.cursor,
            theme.selection,
            theme.warning,
            theme.failure,
            theme.success,
            theme.progress,
        ]
    }

    fn hex_color(hex: &str) -> Color {
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex");
        Color::Rgb(channel(1), channel(3), channel(5))
    }

    /// A role the theme's Modern block declares itself; a role it lacks fails.
    fn modern_role_srgb(theme: &str, role: &str) -> (u8, u8, u8) {
        let modern = parse_declarations(extract_block(
            DESKTOP_TOKENS_CSS,
            &format!(":root[data-theme=\"{theme}\"][data-background=\"modern\"]"),
        ));
        assert!(modern.contains_key(role), "{theme} Modern lacks --{role}");
        let (l, c, h) = parse_oklch(&resolve_role(role, &modern, &HashMap::new()));
        oklch_to_srgb8(l, c, h)
    }

    #[test]
    fn modern_truecolor_roles_equal_the_modern_tokens() {
        let default_accents =
            quickthorn_core::resolve_accent_colors("brass", BackgroundChoice::Modern)
                .expect("modern default accents");
        for (choice, name) in THEMES {
            let theme = TuiTheme::from_look_capabilities(
                look(choice, BackgroundChoice::Modern, "brass"),
                true,
                false,
            );
            // Porcelain's folder names use the action color, as in Daylight.
            let directory = if choice == ThemeChoice::Light {
                "action"
            } else {
                "entry-dir"
            };
            for (actual, role) in [
                (theme.surface.fg, "text-primary"),
                (theme.surface.bg, "surface-base"),
                (theme.primary.fg, "text-primary"),
                (theme.border.fg, "border-subtle"),
                (theme.active_border.fg, "accent"),
                (theme.muted.fg, "text-secondary"),
                (theme.directory.fg, directory),
                (theme.symlink.fg, "entry-symlink"),
                (theme.selection.fg, "selection-text"),
                (theme.selection.bg, "selection-bg"),
                (theme.warning.fg, "notice"),
                (theme.failure.fg, "danger"),
                (theme.success.fg, "syntax-string"),
                (theme.progress.fg, "action"),
            ] {
                assert_rgb_within_1(
                    actual,
                    modern_role_srgb(name, role),
                    &format!("{name} {role}"),
                );
            }
            let expected_default_accent = match choice {
                ThemeChoice::Light => &default_accents.light.accent,
                ThemeChoice::Dark => &default_accents.dark.accent,
                _ => &default_accents.night_quickthorn.accent,
            };
            assert_eq!(
                theme.active_border.fg,
                Some(hex_color(expected_default_accent)),
                "{name} default accent matches core"
            );
            for (slot, suffix, _) in super::FILE_COLOR_SLOTS {
                let role = format!("file-color-{suffix}");
                assert_rgb_within_1(theme.file_color(slot), modern_role_srgb(name, &role), &role);
            }
        }
    }

    #[test]
    fn modern_text_roles_are_readable() {
        fn luminance(color: Option<Color>) -> f64 {
            let Some(Color::Rgb(r, g, b)) = color else {
                panic!("controlled RGB required")
            };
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
        for (choice, name) in THEMES {
            for accent in accents() {
                let theme = TuiTheme::from_look_capabilities(
                    look(choice, BackgroundChoice::Modern, accent),
                    true,
                    false,
                );
                for style in [
                    theme.primary,
                    theme.muted,
                    theme.selection,
                    theme.active_border,
                    theme.directory,
                    theme.symlink,
                    theme.warning,
                    theme.failure,
                    theme.progress,
                    theme.success,
                ] {
                    let (fg, bg) = (luminance(style.fg), luminance(style.bg));
                    let contrast = (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05);
                    assert!(contrast >= 4.5, "{name} {accent}: {style:?} {contrast}");
                }
            }
        }
    }

    #[test]
    fn an_accent_changes_only_the_active_border_to_cores_color() {
        for (choice, _) in THEMES {
            for background in BACKGROUNDS {
                let brass = TuiTheme::from_look_capabilities(
                    look(choice, background, "brass"),
                    true,
                    false,
                );
                for accent in accents().filter(|accent| *accent != "brass") {
                    let theme = TuiTheme::from_look_capabilities(
                        look(choice, background, accent),
                        true,
                        false,
                    );
                    let colors =
                        quickthorn_core::resolve_accent_colors(accent, background).expect("accent");
                    let roles = match choice {
                        ThemeChoice::Light => colors.light,
                        ThemeChoice::Dark => colors.dark,
                        _ => colors.night_quickthorn,
                    };
                    assert_eq!(
                        theme.active_border,
                        brass.active_border.fg(hex_color(&roles.accent)),
                        "{choice:?} {background:?} {accent}"
                    );
                    assert_eq!(
                        TuiTheme {
                            active_border: brass.active_border,
                            ..theme
                        },
                        brass,
                        "only the active border follows the accent"
                    );
                }
            }
        }
    }

    #[test]
    fn without_24_bit_color_a_named_accent_uses_a_named_color() {
        // (accent, on Daylight's white, on the other themes' black)
        for (accent, on_light, on_dark) in [
            ("teal", Color::Cyan, Color::Cyan),
            ("green", Color::Green, Color::Green),
            ("violet", Color::Magenta, Color::Magenta),
            ("pink", Color::Magenta, Color::LightMagenta),
            ("graphite", Color::Black, Color::White),
        ] {
            for (choice, _) in THEMES {
                let expected = if choice == ThemeChoice::Light {
                    on_light
                } else {
                    on_dark
                };
                let plain = TuiTheme::from_capabilities(choice, false, false);
                for background in BACKGROUNDS {
                    let theme = TuiTheme::from_look_capabilities(
                        look(choice, background, accent),
                        false,
                        false,
                    );
                    assert_eq!(
                        theme.active_border.fg,
                        Some(expected),
                        "{choice:?} {accent}"
                    );
                    assert_ne!(theme.active_border.fg, theme.border.fg, "stands out");
                    assert_ne!(theme.active_border.fg, theme.surface.bg, "visible");
                    assert_eq!(
                        TuiTheme {
                            active_border: plain.active_border,
                            ..theme
                        },
                        plain
                    );
                }
            }
        }
    }

    #[test]
    fn without_24_bit_color_modern_and_custom_change_nothing_and_no_rgb_appears() {
        for choice in ALL_THEMES {
            let plain = TuiTheme::from_capabilities(choice, false, false);
            for background in BACKGROUNDS {
                for accent in accents() {
                    let theme = TuiTheme::from_look_capabilities(
                        look(choice, background, accent),
                        false,
                        false,
                    );
                    if accent == "brass" || accent == CUSTOM {
                        assert_eq!(theme, plain, "{choice:?} {background:?} {accent}");
                    }
                    for style in styles(&theme) {
                        assert!(!matches!(style.fg, Some(Color::Rgb(..))));
                        assert!(!matches!(style.bg, Some(Color::Rgb(..))));
                    }
                    for (slot, _, _) in super::FILE_COLOR_SLOTS {
                        assert!(!matches!(theme.file_color(slot), Some(Color::Rgb(..))));
                    }
                }
            }
        }
    }

    #[test]
    fn system_and_colorless_terminals_ignore_background_and_accent() {
        for choice in ALL_THEMES {
            for truecolor in [false, true] {
                for background in BACKGROUNDS {
                    for accent in accents() {
                        let chosen = look(choice, background, accent);
                        assert_eq!(
                            TuiTheme::from_look_capabilities(chosen, truecolor, true),
                            TuiTheme::from_capabilities(choice, truecolor, true),
                            "colorless {choice:?} {background:?} {accent}"
                        );
                        if choice == ThemeChoice::System {
                            assert_eq!(
                                TuiTheme::from_look_capabilities(chosen, truecolor, false),
                                TuiTheme::from_capabilities(choice, truecolor, false),
                                "System {background:?} {accent}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_default_look_is_unchanged() {
        for choice in ALL_THEMES {
            for truecolor in [false, true] {
                for monochrome in [false, true] {
                    let old = TuiTheme::from_capabilities(choice, truecolor, monochrome);
                    let chosen = look(choice, BackgroundChoice::Standard, "brass");
                    assert_eq!(
                        TuiTheme::from_look_capabilities(chosen, truecolor, monochrome),
                        old
                    );
                }
            }
        }
    }
}
