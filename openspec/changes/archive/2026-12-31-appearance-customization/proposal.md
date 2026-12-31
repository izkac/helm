## Why

A test user reported that light mode is too bright and dark mode too dark. The Daylight listing is almost pure white (lightness 0.997), and both dark themes sit near black (0.21 and 0.195), so changing theme gives no relief. People also cannot choose an accent color, and System always uses neutral Dark on a dark device.

Two independent design proposals agreed on the order of work: backgrounds first, accent second. The user approved the interactive mockup `design/appearance-customization/preview.html` on December 31, 2026.

## What Changes

- **Background: Standard or Soft**, for every theme. Standard is today's look and stays the default.
- **Accent color**: Brass (default), Teal, Green, Violet, Pink, Graphite, or a custom color. It marks the active pane, the current file, keyboard focus and search matches.
- A custom color that would be hard to see is made lighter or darker automatically, and Settings says so.
- **When your device is dark**: System can use Dark (default) or Night Quickthorn.
- Pressed buttons and the disk usage bar change from brass to the action blue, so the accent has one meaning. Brass notices keep their color whatever the accent is.
- The Appearance screen shows the sample first and all four themes in one row. Row, icon and folder tree settings move under **Rows, icons and more**.
- The outline around the current file in Dark's inactive pane becomes easier to see (2.3:1 today, at least 3:1 after).
- The System tile shows the theme a dark device really gets. Today it draws Night Quickthorn while the app uses Dark.
- The terminal app follows Background and Accent. `quickthorn-cli` can read, preview and change all three settings.

Not changed: theme IDs, the default theme, theme-cycle order, the Standard palettes apart from that outline, selection and folder colors, density, icon and hover settings.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `desktop-theming`: Soft palettes, accent roles, and how System resolves.
- `settings-store`: `ui.background`, `ui.accent` and `ui.system_dark_theme`.
- `frontend-api`: resolved accent colors in the settings snapshot and a preview query.
- `desktop-config-ui`: Appearance layout and the new controls.
- `quickthorn-tui`: Soft and accent in the terminal roles and Settings.

## Impact

- **Code:** `quickthorn-api` settings types; `quickthorn-core` settings, dispatch and a new accent color module; `quickthorn-cli` settings; desktop `tokens.css`, `base.css`, `theme.ts`, `AppearanceSection.tsx`, `settingsSearch.ts`, the toolbar theme menu and `window_theme.rs`; terminal `theme.rs` and `settings.rs`.
- **Behavior people will notice at the defaults:** blue pressed buttons and usage bar, and the rearranged Appearance screen.
- **Compatibility:** all new fields are optional with defaults. The settings file version stays 1.
- **Other work in flight:** the `clear-clipboard` branch changes the same settings files and holds ADR-0226. This change uses ADR-0227; whichever lands second merges.
- **Later:** text size, stronger contrast, fonts, tint, the device's accent color, selection color.

## Decision record

This change is recorded as ADR-0227 (docs/adr/0227-core-resolves-accent-colors-and-soft-is-a-second-axis.md).
