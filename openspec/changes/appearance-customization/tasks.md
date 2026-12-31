## 1. Palettes, settings and accent colors

- [x] 1.1 Add the three Soft palettes to `tokens.css`, starting from `design/appearance-customization/preview.html`, the `--notice` role with today's brass in every palette, and a Standard Dark `--cursor-outline-inactive` that reaches 3:1. Extend `check-contrast.mjs` first so it fails without them. Verify that the gate covers all six palettes, that a Soft palette missing one role fails by name, that the Dark exemption is gone, and that every other Standard value is unchanged.
- [x] 1.2 Test, then add, `ui.background`, `ui.accent` and `ui.system_dark_theme` to the API types, core settings, `UpdateSettings` and `settings.toml.example`. Verify defaults for an older file, round trips, lowercase storage, refusals that name the key and write nothing, and reviewed schema snapshots.
- [x] 1.3 Test, then implement, the accent color module in `quickthorn-core`. Verify contrast floors for all presets and a set of extreme custom colors on all six palettes, hue kept, the lighter, darker, selection and warning reports, and a parity test that reads `tokens.css`.
- [x] 1.4 Add the resolved colors to the settings snapshot, the `AccentColors` query and `quickthorn-cli settings accents`, with get, set, `--dry-run` and `--json` for the three fields. Verify with `apps/quickthorn-cli/tests/appearance_settings.rs` using fresh processes: save, reopen, compare resolved colors, preview without a write, and refuse a bad value.

## 2. Desktop colors

- [ ] 2.1 Sort every `--accent*` use into accent, action or notice in all stylesheets. Verify with a source test that lists the allowed accent selectors and fails on a new one, plus the contrast gate for the new pairs.
- [ ] 2.2 Test, then implement, background, device-dark theme and accent in `theme.ts` and startup: the resolved `data-theme`, `data-background`, the accent style element and the device-change listener. Verify with DOM tests: applied before mount, a device change without a core request, failed settings read, Brass writing no style, and malformed colors ignored. Update the tests and self-checks that expect no attribute in System mode.
- [ ] 2.3 Make the native window frame follow Background, and resync it when Background changes. Verify caption colors for all six palettes against `tokens.css` and that System still leaves the native theme unset.

## 3. Appearance screen

- [ ] 3.1 Move the sample first, show four tiles, and put the row, icon and folder tree settings in Rows, icons and more. Verify with DOM tests that every existing control and its test ID is still there, that search opens the group and focuses the control, and that the System tile draws the chosen dark theme.
- [ ] 3.2 Add Background and the device-dark choice with help text, reset and search words. Verify saved, refused and out-of-order writes, keyboard use, and that the device choice appears only with System.
- [ ] 3.3 Add the accent swatches and custom color with preview, notes and code field. Verify with DOM tests: preview without a write and without changing panes, save on close, invalid code kept and explained, late previews ignored, and accessible names.
- [ ] 3.4 Make the toolbar theme menu's color samples follow Background and the device-dark choice. Verify with the menu's existing tests plus one for each new setting.

## 4. Terminal

- [ ] 4.1 Test, then implement, Soft roles and the accent in the terminal theme. Verify the RGB values against `tokens.css` and core, unchanged output at the defaults, named-color mapping, no RGB without 24-bit color, colorless output, and warnings that do not follow the accent.
- [ ] 4.2 Add Background, Accent color and the device-dark theme to terminal Settings and its search, with notes where a choice has no effect. Verify saving, refusal, custom entry and reopening with the settings screen tests.

## 5. Documentation and acceptance

- [ ] 5.1 Update the user guide, running guide, `settings-ux.md` vocabulary, `agent-settings-guide.md`, `AGENT-INDEX.md` and the visual contract's corrections. Verify every key, value and command named against the CLI.
- [ ] 5.2 Add the native desktop spec `appearance-customization-native.spec.ts` and the terminal script `appearance-pty.py`. Verify in the real apps: choose Soft and a custom accent, read the painted colors of the active pane, current row, selection and usage bar, restart, and find the same colors; then change the same settings through the CLI and see them after reopening. Update existing specs only where the approved behavior changed.
- [ ] 5.3 Compare the app with the approved mockup in all six palettes, with Brass, Teal and one custom accent, at 1280×800 and 1024×768. Record the outcome in words; do not commit captures.
