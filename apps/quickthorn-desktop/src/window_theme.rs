//! Keep the native OS window frame synchronized with Quickthorn's active theme.
//!
//! Native window decorations remain OS-drawn (ADR-0101 / `desktop-shell`
//! spec): Quickthorn does not paint fake titlebars or window controls. Without this
//! module, however, the native titlebar stays stuck in whatever default light
//! or dark mode the OS booted the window in — leaving a bright white Windows
//! titlebar above a Night Quickthorn or Dark workspace.
//!
//! Every platform gets Tauri's `window.set_theme(Option<tauri::Theme>)`:
//! - `System` -> `None` (follow the OS theme, including live OS changes)
//! - `Light` -> `Some(tauri::Theme::Light)`
//! - `Dark` | `NightQuickthorn` -> `Some(tauri::Theme::Dark)`
//!
//! On Windows, `window.set_theme` toggles `DWMWA_USE_IMMERSIVE_DARK_MODE`
//! (supported on Windows 10 1809+ and Windows 11) and repaints the non-client
//! frame immediately. On Windows 11 (build 22000+), we additionally set
//! `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`, and `DWMWA_BORDER_COLOR` to the
//! `--surface-chrome`, `--text-primary`, and `--border-subtle` values that
//! `frontend/src/styles/tokens.css` gives the theme and background (and
//! `DWMWA_COLOR_DEFAULT` in `System` mode, with any background). Windows 10 returns an error for those Win11-only attributes,
//! which is safely ignored while dark/light immersive mode stays active.

use quickthorn_api::{BackgroundChoice, Command, ThemeChoice};
use tauri::{AppHandle, Manager, Runtime, Theme, WebviewWindow};

/// The settings that decide the native window frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowAppearance {
    pub theme: ThemeChoice,
    pub background: BackgroundChoice,
}

/// Win32 `DWMWA_COLOR_DEFAULT` sentinel: restore OS-chosen caption/text/border
/// colors when the user returns to `System` theme.
#[cfg(any(windows, test))]
pub(crate) const DWM_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

/// Win32 `COLORREF` (`0x00BBGGRR`) values for the Windows 11 DWM titlebar.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WindowsCaptionColors {
    pub caption: u32,
    pub text: u32,
    pub border: u32,
}

/// Pack 8-bit sRGB channels into a Win32 `COLORREF` (`0x00BBGGRR`).
#[cfg(any(windows, test))]
pub(crate) const fn colorref(r: u8, g: u8, b: u8) -> u32 {
    ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
}

/// Map Quickthorn's persisted [`ThemeChoice`] onto Tauri's native window theme.
pub(crate) const fn native_theme(theme: ThemeChoice) -> Option<Theme> {
    match theme {
        ThemeChoice::System => None,
        ThemeChoice::Light => Some(Theme::Light),
        ThemeChoice::Dark | ThemeChoice::NightQuickthorn => Some(Theme::Dark),
    }
}

/// The Windows 11 DWM caption, title text and border colors: the theme's
/// `--surface-chrome`, `--text-primary` and `--border-subtle` in `tokens.css`
/// (a test compares them). `System` gets `DWMWA_COLOR_DEFAULT`, so Windows
/// paints its own colors.
#[cfg(any(windows, test))]
pub(crate) const fn windows_caption_colors(appearance: WindowAppearance) -> WindowsCaptionColors {
    const fn colors(
        caption: (u8, u8, u8),
        text: (u8, u8, u8),
        border: (u8, u8, u8),
    ) -> WindowsCaptionColors {
        WindowsCaptionColors {
            caption: colorref(caption.0, caption.1, caption.2),
            text: colorref(text.0, text.1, text.2),
            border: colorref(border.0, border.1, border.2),
        }
    }
    use BackgroundChoice::{Modern, Standard};
    match (appearance.theme, appearance.background) {
        (ThemeChoice::System, _) => WindowsCaptionColors {
            caption: DWM_COLOR_DEFAULT,
            text: DWM_COLOR_DEFAULT,
            border: DWM_COLOR_DEFAULT,
        },
        (ThemeChoice::Dark, Standard) => colors((30, 33, 37), (230, 232, 235), (45, 49, 53)),
        (ThemeChoice::Dark, Modern) => colors((32, 32, 31), (241, 238, 232), (70, 70, 66)),
        (ThemeChoice::Light, Standard) => colors((249, 250, 251), (33, 41, 59), (219, 225, 231)),
        (ThemeChoice::Light, Modern) => colors((233, 233, 230), (35, 41, 51), (209, 212, 215)),
        (ThemeChoice::NightQuickthorn, Standard) => {
            colors((10, 20, 29), (240, 243, 246), (34, 43, 53))
        }
        (ThemeChoice::NightQuickthorn, Modern) => {
            colors((22, 38, 51), (239, 245, 250), (60, 81, 99))
        }
    }
}

/// Whether `command` can mutate `ui.theme` or `ui.background` and therefore
/// requires syncing the native window frame once core confirms the command succeeded.
pub(crate) fn command_may_change_theme(command: &Command) -> bool {
    match command {
        Command::UpdateSettings { theme, dock, .. } => theme.is_some() || dock.background.is_some(),
        Command::Execute { id, .. } => id == "ui.theme_cycle",
        _ => false,
    }
}

/// Apply `appearance` immediately to every open webview window. Must be called from
/// the main UI thread (e.g. inside `tauri::Builder::setup` or
/// `AppHandle::run_on_main_thread`).
pub(crate) fn apply_to_app<R: Runtime>(app: &AppHandle<R>, appearance: WindowAppearance) {
    for window in app.webview_windows().values() {
        apply_to_window(window, appearance);
    }
}

/// Schedule a native window theme update on the main UI thread.
pub(crate) fn sync_app<R: Runtime>(app: &AppHandle<R>, appearance: WindowAppearance) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        apply_to_app(&handle, appearance);
    });
}

fn apply_to_window<R: Runtime>(window: &WebviewWindow<R>, appearance: WindowAppearance) {
    let _ = window.set_theme(native_theme(appearance.theme));
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        apply_windows_dwm_colors(hwnd, appearance);
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_dwm_colors(hwnd: windows::Win32::Foundation::HWND, appearance: WindowAppearance) {
    use std::ffi::c_void;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
        DWMWINDOWATTRIBUTE,
    };

    let colors = windows_caption_colors(appearance);
    let set_attr = |attribute: DWMWINDOWATTRIBUTE, value: u32| {
        // SAFETY: `hwnd` is a valid top-level window handle owned by Tauri on
        // the UI thread, and `value` is a stack-local `u32` whose size matches
        // `cbAttribute` (`sizeof(COLORREF)`). Unsupported attributes on
        // Windows 10 return `E_INVALIDARG`, which we ignore.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&raw const value).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    };

    set_attr(DWMWA_CAPTION_COLOR, colors.caption);
    set_attr(DWMWA_TEXT_COLOR, colors.text);
    set_attr(DWMWA_BORDER_COLOR, colors.border);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_every_theme_choice_to_its_native_window_theme() {
        assert_eq!(native_theme(ThemeChoice::System), None);
        assert_eq!(native_theme(ThemeChoice::Light), Some(Theme::Light));
        assert_eq!(native_theme(ThemeChoice::Dark), Some(Theme::Dark));
        assert_eq!(
            native_theme(ThemeChoice::NightQuickthorn),
            Some(Theme::Dark)
        );
    }

    #[test]
    fn packs_win32_colorref_in_bgr_byte_order() {
        // Win32 COLORREF is 0x00BBGGRR, not 0x00RRGGBB.
        assert_eq!(colorref(0x12, 0x34, 0x56), 0x0056_3412);
    }

    const TOKENS: &str = include_str!("../frontend/src/styles/tokens.css");

    /// Declarations of the top-level rule that lists `selector`.
    fn declarations(selector: &str) -> Vec<(String, String)> {
        let mut css = TOKENS.to_owned();
        while let Some(start) = css.find("/*") {
            let end = start + css[start..].find("*/").expect("closed comment") + 2;
            css.replace_range(start..end, "");
        }
        let (mut depth, mut start, mut prelude) = (0, 0, String::new());
        for (at, ch) in css.char_indices() {
            if ch == '{' {
                if depth == 0 {
                    prelude = css[start..at].trim().to_owned();
                    start = at + 1;
                }
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                if depth == 0 {
                    if prelude.split(',').any(|listed| listed.trim() == selector) {
                        return css[start..at]
                            .split(';')
                            .filter_map(|declaration| declaration.split_once(':'))
                            .map(|(name, value)| (name.trim().into(), value.trim().into()))
                            .collect();
                    }
                    start = at + 1;
                }
            }
        }
        panic!("tokens.css has no rule for {selector}");
    }

    /// The `COLORREF` the cascade gives `role` in this palette.
    fn token_color(theme: &str, background: BackgroundChoice, role: &str) -> u32 {
        let mut roles: std::collections::HashMap<String, String> =
            declarations(":root").into_iter().collect();
        if theme != "dark" {
            roles.extend(declarations(&format!(":root[data-theme=\"{theme}\"]")));
        }
        if background == BackgroundChoice::Modern {
            roles.extend(declarations(&format!(
                ":root[data-theme=\"{theme}\"][data-background=\"modern\"]"
            )));
        }
        let mut value = roles[role].as_str();
        while let Some(name) = value.strip_prefix("var(").and_then(|v| v.strip_suffix(')')) {
            value = roles[name].as_str();
        }
        let channels: Vec<f64> = value
            .strip_prefix("oklch(")
            .and_then(|v| v.strip_suffix(')'))
            .expect("an opaque oklch() color")
            .split_whitespace()
            .map(|channel| channel.parse().expect("number"))
            .collect();
        oklch_colorref(channels[0], channels[1], channels[2])
    }

    fn oklch_colorref(l: f64, c: f64, h: f64) -> u32 {
        let (b, a) = h.to_radians().sin_cos();
        let (a, b) = (c * a, c * b);
        let long = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
        let medium = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
        let short = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powi(3);
        let encode = |linear: f64| {
            let linear = linear.clamp(0.0, 1.0);
            let srgb = if linear <= 0.003_130_8 {
                12.92 * linear
            } else {
                1.055 * linear.powf(1.0 / 2.4) - 0.055
            };
            (srgb * 255.0).round() as u8
        };
        colorref(
            encode(4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short),
            encode(-1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short),
            encode(-0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_701 * short),
        )
    }

    #[test]
    fn windows_caption_colors_match_tokens_in_every_palette() {
        for (theme, id) in [
            (ThemeChoice::Dark, "dark"),
            (ThemeChoice::Light, "light"),
            (ThemeChoice::NightQuickthorn, "night-quickthorn"),
        ] {
            for background in [BackgroundChoice::Standard, BackgroundChoice::Modern] {
                let colors = windows_caption_colors(WindowAppearance { theme, background });
                assert_eq!(
                    colors,
                    WindowsCaptionColors {
                        caption: token_color(id, background, "--surface-chrome"),
                        text: token_color(id, background, "--text-primary"),
                        border: token_color(id, background, "--border-subtle"),
                    },
                    "{id} {background:?}"
                );
            }
        }
    }

    #[test]
    fn system_leaves_the_native_frame_alone_with_any_background() {
        assert_eq!(native_theme(ThemeChoice::System), None);
        for background in [BackgroundChoice::Standard, BackgroundChoice::Modern] {
            let colors = windows_caption_colors(WindowAppearance {
                theme: ThemeChoice::System,
                background,
            });
            assert_eq!(colors.caption, DWM_COLOR_DEFAULT);
            assert_eq!(colors.text, DWM_COLOR_DEFAULT);
            assert_eq!(colors.border, DWM_COLOR_DEFAULT);
        }
    }

    #[test]
    fn identifies_only_commands_that_can_change_theme() {
        let update_theme: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "theme": "night-quickthorn" }
        }))
        .expect("UpdateSettings with theme");
        assert!(command_may_change_theme(&update_theme));

        let update_other: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "density": "compact" }
        }))
        .expect("UpdateSettings without theme");
        assert!(!command_may_change_theme(&update_other));

        let update = |value: serde_json::Value| -> Command {
            serde_json::from_value(serde_json::json!({ "UpdateSettings": value }))
                .expect("UpdateSettings")
        };
        assert!(command_may_change_theme(&update(
            serde_json::json!({ "background": "modern" })
        )));
        // Neither changes the frame: System keeps the native theme unset.
        assert!(!command_may_change_theme(&update(
            serde_json::json!({ "accent": "teal", "system_dark_theme": "night-quickthorn" })
        )));

        let cycle = Command::Execute {
            binding_chord: None,
            id: "ui.theme_cycle".into(),
            args: serde_json::Value::Null,
        };
        assert!(command_may_change_theme(&cycle));

        let other_exec = Command::Execute {
            binding_chord: None,
            id: "panel.switch".into(),
            args: serde_json::Value::Null,
        };
        assert!(!command_may_change_theme(&other_exec));

        assert!(!command_may_change_theme(&Command::ResetKeymap {
            chord: None
        }));
    }

    #[test]
    fn persisted_theme_tracks_startup_updates_refusals_and_theme_cycle() {
        let root = tempfile::tempdir().expect("workspace root");
        let stores = tempfile::tempdir().expect("stores");
        std::fs::write(
            stores.path().join("settings.toml"),
            "[ui]\ntheme = \"night-quickthorn\"\n",
        )
        .expect("seed settings.toml");

        let state = crate::test_support::open_isolated(root.path(), stores.path());
        let stored = || crate::bridge::current_appearance(&state);
        let theme = || stored().map(|appearance| appearance.theme);
        assert_eq!(theme(), Some(ThemeChoice::NightQuickthorn));
        assert_eq!(native_theme(theme().expect("theme")), Some(Theme::Dark));
        assert_eq!(
            stored().map(|appearance| appearance.background),
            Some(BackgroundChoice::Standard)
        );

        let to_modern: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "background": "modern" }
        }))
        .expect("UpdateSettings modern");
        crate::bridge::dispatch(&state, to_modern).expect("switch to modern");
        assert_eq!(
            stored(),
            Some(WindowAppearance {
                theme: ThemeChoice::NightQuickthorn,
                background: BackgroundChoice::Modern,
            })
        );

        let to_light: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "theme": "light" }
        }))
        .expect("UpdateSettings light");
        crate::bridge::dispatch(&state, to_light).expect("switch to light");
        assert_eq!(theme(), Some(ThemeChoice::Light));
        assert_eq!(native_theme(theme().expect("theme")), Some(Theme::Light));

        // An invalid theme write must fail and leave the stored theme intact.
        let invalid: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "theme": "solarized" }
        }))
        .expect("UpdateSettings invalid");
        assert!(crate::bridge::dispatch(&state, invalid).is_err());
        assert_eq!(theme(), Some(ThemeChoice::Light));

        // Cycling advances Light -> NightQuickthorn -> System -> Dark.
        for expected in [
            ThemeChoice::NightQuickthorn,
            ThemeChoice::System,
            ThemeChoice::Dark,
        ] {
            crate::bridge::dispatch(
                &state,
                Command::Execute {
                    binding_chord: None,
                    id: "ui.theme_cycle".into(),
                    args: serde_json::Value::Null,
                },
            )
            .expect("cycle theme");
            assert_eq!(theme(), Some(expected));
        }
    }
}
