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
//! `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`, and `DWMWA_BORDER_COLOR` to each
//! theme's measured `--surface-chrome`, `--text-primary`, and `--border-subtle`
//! values from `frontend/src/styles/tokens.css` (and `DWMWA_COLOR_DEFAULT` in
//! `System` mode). Windows 10 returns an error for those Win11-only attributes,
//! which is safely ignored while dark/light immersive mode stays active.

use quickthorn_api::{Command, ThemeChoice};
use tauri::{AppHandle, Manager, Runtime, Theme, WebviewWindow};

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

/// Map Quickthorn's persisted [`ThemeChoice`] onto Windows 11 DWM caption, title
/// text, and border colors derived from `frontend/src/styles/tokens.css`:
///
/// - `Dark`: `--surface-chrome` `#1e2125`, `--text-primary` `#e6e8eb`, `--border-subtle` `#2d3135`
/// - `Light` (Daylight): `--surface-chrome` `#f9fafb`, `--text-primary` `#21293b`, `--border-subtle` `#dbe1e7`
/// - `NightQuickthorn`: `--surface-chrome` `#0a141d`, `--text-primary` `#f0f3f6`, `--border-subtle` `#222b35`
/// - `System`: `DWMWA_COLOR_DEFAULT` so Windows paints its own theme color
#[cfg(any(windows, test))]
pub(crate) const fn windows_caption_colors(theme: ThemeChoice) -> WindowsCaptionColors {
    match theme {
        ThemeChoice::System => WindowsCaptionColors {
            caption: DWM_COLOR_DEFAULT,
            text: DWM_COLOR_DEFAULT,
            border: DWM_COLOR_DEFAULT,
        },
        ThemeChoice::Dark => WindowsCaptionColors {
            caption: colorref(30, 33, 37),
            text: colorref(230, 232, 235),
            border: colorref(45, 49, 53),
        },
        ThemeChoice::Light => WindowsCaptionColors {
            caption: colorref(249, 250, 251),
            text: colorref(33, 41, 59),
            border: colorref(219, 225, 231),
        },
        ThemeChoice::NightQuickthorn => WindowsCaptionColors {
            caption: colorref(10, 20, 29),
            text: colorref(240, 243, 246),
            border: colorref(34, 43, 53),
        },
    }
}

/// Whether `command` can mutate `ui.theme` and therefore requires syncing the
/// native window frame once core confirms the command succeeded.
pub(crate) fn command_may_change_theme(command: &Command) -> bool {
    match command {
        Command::UpdateSettings { theme: Some(_), .. } => true,
        Command::Execute { id, .. } => id == "ui.theme_cycle",
        _ => false,
    }
}

/// Apply `theme` immediately to every open webview window. Must be called from
/// the main UI thread (e.g. inside `tauri::Builder::setup` or
/// `AppHandle::run_on_main_thread`).
pub(crate) fn apply_to_app<R: Runtime>(app: &AppHandle<R>, theme: ThemeChoice) {
    for window in app.webview_windows().values() {
        apply_to_window(window, theme);
    }
}

/// Schedule a native window theme update on the main UI thread.
pub(crate) fn sync_app<R: Runtime>(app: &AppHandle<R>, theme: ThemeChoice) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        apply_to_app(&handle, theme);
    });
}

fn apply_to_window<R: Runtime>(window: &WebviewWindow<R>, theme: ThemeChoice) {
    let _ = window.set_theme(native_theme(theme));
    #[cfg(target_os = "windows")]
    if let Ok(hwnd) = window.hwnd() {
        apply_windows_dwm_colors(hwnd, theme);
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_dwm_colors(hwnd: windows::Win32::Foundation::HWND, theme: ThemeChoice) {
    use std::ffi::c_void;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
        DWMWINDOWATTRIBUTE,
    };

    let colors = windows_caption_colors(theme);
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

    #[test]
    fn windows_caption_colors_match_tokens_and_restore_default_for_system() {
        let system = windows_caption_colors(ThemeChoice::System);
        assert_eq!(system.caption, DWM_COLOR_DEFAULT);
        assert_eq!(system.text, DWM_COLOR_DEFAULT);
        assert_eq!(system.border, DWM_COLOR_DEFAULT);

        let dark = windows_caption_colors(ThemeChoice::Dark);
        let light = windows_caption_colors(ThemeChoice::Light);
        let night = windows_caption_colors(ThemeChoice::NightQuickthorn);

        assert_eq!(dark.caption, colorref(30, 33, 37));
        assert_eq!(light.caption, colorref(249, 250, 251));
        assert_eq!(night.caption, colorref(10, 20, 29));
        assert_ne!(
            dark.caption, night.caption,
            "Night Quickthorn and neutral Dark must keep distinct Windows 11 caption colors"
        );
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
        assert_eq!(
            crate::bridge::current_theme(&state),
            Some(ThemeChoice::NightQuickthorn)
        );
        assert_eq!(
            native_theme(crate::bridge::current_theme(&state).expect("theme")),
            Some(Theme::Dark)
        );

        let to_light: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "theme": "light" }
        }))
        .expect("UpdateSettings light");
        crate::bridge::dispatch(&state, to_light).expect("switch to light");
        assert_eq!(
            crate::bridge::current_theme(&state),
            Some(ThemeChoice::Light)
        );
        assert_eq!(
            native_theme(crate::bridge::current_theme(&state).expect("theme")),
            Some(Theme::Light)
        );

        // An invalid theme write must fail and leave the stored theme intact.
        let invalid: Command = serde_json::from_value(serde_json::json!({
            "UpdateSettings": { "theme": "solarized" }
        }))
        .expect("UpdateSettings invalid");
        assert!(crate::bridge::dispatch(&state, invalid).is_err());
        assert_eq!(
            crate::bridge::current_theme(&state),
            Some(ThemeChoice::Light)
        );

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
            assert_eq!(crate::bridge::current_theme(&state), Some(expected));
        }
    }
}
