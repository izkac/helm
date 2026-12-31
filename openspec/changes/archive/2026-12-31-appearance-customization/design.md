## Context

Colors are role tokens in `tokens.css`; components never use literal colors. ADR-0099 separates brass (where the keyboard is) from blue (actions and selection). `check-contrast.mjs` checks every theme. The terminal reads `tokens.css` for file colors and hard-codes its other RGB values. ADR-0049 lets CSS alone handle System mode.

## Goals and non-goals

Goals: relief from very bright and very dark backgrounds, a personal accent, readable text for every choice, and the same result in desktop, terminal and CLI.

Non-goals: text size, fonts, tint, device accent color, per-element color pickers, custom CSS, transparency, new themes.

## Decisions

### 1. Soft is a second axis, with hand-made palettes

`data-background="soft"` on the root selects a Soft palette for the current theme. Each of the three is written by hand in `tokens.css`, starting from the approved mockup's values, and covers every color role the theme defines. Each has its own character and sits between light and dark: Daylight Soft is sand, Dark Soft is a warm stone gray, and Night Quickthorn Soft is dusk, a mid violet-blue. In Daylight Soft the current row is lighter than the listing, not darker. Standard blocks change in one role only: Dark gets its own `--cursor-outline-inactive` at 3:1 or better, instead of borrowing `--border-strong`, and its contrast exemption is removed.

Rejected: Standard with only its brightness changed (it reads like a dimmer, not a choice), separate Paper and Slate themes (more tiles, no soft Night Quickthorn) and a brightness slider (muddy in-between states that cannot all be checked).

### 2. Core resolves accent colors

A pure module in `quickthorn-core` turns an accent plus a theme and background into the roles `accent`, `accent_hover`, `accent_ink`, `accent_edge`, `cursor_outline` and `cursor_bg`, as `#rrggbb`. It keeps the hue, reduces saturation only to stay displayable, and moves lightness away from the background only until the floor is met: 4.5:1 for text roles and 3:1 for edges, on the base, raised and sunken surfaces.

The module holds the surface colors it needs. A core test reads `tokens.css` and fails if the two differ.

Brass is not computed. Its values live in `tokens.css`, so the default look keeps its exact approved colors.

Rejected: computing in the desktop frontend. The terminal and CLI would then disagree or need a copy.

### 3. The snapshot carries resolved colors; a query previews them

`Query::Settings` includes the resolved colors for all three themes at the stored background, so startup needs no second request and a device switch needs none at all. `Query::AccentColors { background, accent }` resolves without saving. The swatches, the custom color preview and `quickthorn-cli settings accents` use it.

The desktop writes the values into one style element, scoped by `data-theme`, so theme tiles show the accent too. Values come from core and are checked as `#rrggbb` before use.

### 4. System resolves to an explicit theme (amends ADR-0049)

`theme.ts` reads `matchMedia("(prefers-color-scheme: dark)")`, sets `data-theme` to the resulting theme and listens for changes. The existing CSS media block stays as the look before settings load and when they cannot be read.

ADR-0049 rejected a listener as unnecessary. It is needed now: with CSS alone, each Soft palette and the dark-side choice would be declared twice. The native window theme stays unset for System, because forcing it would change what the webview reports as the device preference.

### 5. The accent has one meaning

Every use of `--accent*` outside `tokens.css` is sorted into three groups:

| Group | Role | Examples |
|---|---|---|
| Keyboard position and search matches | `--accent*` | active pane and tab, current row, focus rings, match highlight |
| Pressed controls and progress | `--action*` | Find and viewer segments, section toggles, usage bar, spinners |
| Notices | `--notice` (new, today's brass) | slow folder, pending status, rename error, missing key |

A source test lists the allowed `--accent*` selectors, so a new use is a deliberate decision.

### 6. Custom color editing

Dragging in the color picker asks core for a preview and changes only the sample and swatch. The setting is saved when the picker closes or a valid code is entered. Notes appear when the color was adjusted, or is close to the selection blue or the warning colors. Nothing is refused except text that is not a color.

### 7. Terminal

With 24-bit color, Daylight, Dark and Night Quickthorn use their Soft RGB roles when Background is Soft. The accent colors the active pane border and cursor marker; warnings keep their color. Without 24-bit color, presets map to the nearest named color, and custom colors and Soft have no effect. System always keeps the terminal's own colors. Settings says so beside each control.

## Risks

- **A role missing from a Soft palette** falls back to Standard and looks wrong. The contrast gate fails when a Soft block lacks a role its theme defines.
- **An accent use is sorted into the wrong group.** The source test lists them all, and review compares both themes with a non-brass accent.
- **Device switching on Linux.** The native desktop suite checks that the window receives a real `matchMedia` change and follows it, when an explicit dark theme gives way to System on a light device. Switching the desktop's own setting while the app runs is covered by the DOM tests only.
- **Conflicts with `clear-clipboard`.** Changes in shared settings files are additive; merge the later branch and regenerate snapshots.
- **Known and unchanged:** three smaller contrast shortfalls in the Standard palettes (Daylight accent edge and cursor outline on the sunken surface, Night secondary text on the hover surface), recorded as a finding.
