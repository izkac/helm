## MODIFIED Requirements

### Requirement: Theme selection by data attribute

The desktop frontend SHALL select its theme from a `data-theme` attribute on the root element. `dark`, `light` and `night-quickthorn` SHALL force that theme regardless of the device preference. When the persisted theme is `system`, the frontend SHALL set the attribute to `light` on a light device and to the persisted `ui.system_dark_theme` on a dark device, and SHALL update it when the device preference changes. Before settings are read, or when they cannot be read, the attribute SHALL be absent and the stylesheet SHALL follow `prefers-color-scheme`. All colors SHALL resolve through role tokens; a theme is a re-picking of role values, never new per-component colors.

#### Scenario: System mode follows the OS

- **WHEN** the persisted theme is `system` and the OS reports a light preference
- **THEN** the light theme renders, and it changes to the chosen dark theme if the OS preference changes while running

#### Scenario: System uses the chosen dark theme

- **WHEN** the persisted theme is `system`, `ui.system_dark_theme` is `night-quickthorn` and the OS reports a dark preference
- **THEN** Night Quickthorn renders and System remains the saved choice

#### Scenario: Explicit theme beats the media query

- **WHEN** the persisted theme is `night-quickthorn` and the OS reports a light preference
- **THEN** Night Quickthorn renders

#### Scenario: Persisted theme applies before first render

- **WHEN** the desktop app starts with any persisted theme, background and accent
- **THEN** all three are applied before the app mounts, so no app frame renders in the wrong colors

### Requirement: Night Quickthorn signature theme
tokens.css SHALL ship night-quickthorn and light at the approved workspace refresh values measured from design/workspace-refresh/night-workspace.png and daylight-workspace.png under VISUAL-CONTRACT.md, replacing Mk II palette values as the redesign target. Night SHALL use ink/slate surfaces and bright neutral text; Daylight SHALL use pale chrome and nearly white listings. Both SHALL retain blue selection and distinct brass cursor roles. Explicit and system-mode light declarations SHALL remain identical. Body text SHALL meet 4.5:1; large text and non-text state indicators SHALL meet 3:1. Inactive cursor outlines SHALL meet 3:1 in night-quickthorn, light and dark, with no exemption. Stored IDs, theme-cycle order and defaults SHALL remain unchanged.

#### Scenario: Contrast verified
- **WHEN** the refreshed palette is finalized
- **THEN** every used text/state role pair meets its contrast floor, verified by computation and a screenshot of the running shell.

#### Scenario: Day watch parity
- **WHEN** explicit light and system-mode light blocks are compared
- **THEN** they declare identical properties and values; both render the approved Daylight roles.

#### Scenario: Inactive cursor outline gated
- **WHEN** the contrast gate runs
- **THEN** cursor-outline-inactive against surface-base is enforced at 3:1 in night-quickthorn, light and dark.

#### Scenario: Existing theme choice survives
- **WHEN** an existing settings file selects light, dark, system or night-quickthorn
- **THEN** the same ID and selection remain valid after the redesign without changing the saved default.

## ADDED Requirements

### Requirement: Every theme has a Soft background
`tokens.css` SHALL provide a Soft palette for `light`, `dark` and `night-quickthorn`, selected by `data-background="soft"` on the root element. Soft SHALL be darker than Standard in Daylight and lighter than Standard in the dark themes. Each Soft palette SHALL also have its own surface hue, distinct from its Standard palette: sand for `light`, warm stone gray for `dark` and violet-blue for `night-quickthorn`. Soft SHALL define every color role its Standard theme defines. Standard palettes SHALL keep their existing values, except the Dark inactive cursor outline. The contrast gate SHALL check every Soft palette at 4.5:1 for text and 3:1 for non-text indicators, and the inactive cursor outline at 3:1 in all six palettes, with no exemptions. Native window frame colors that Quickthorn sets SHALL follow the chosen background.

#### Scenario: Soft applies live
- **WHEN** the user chooses Soft
- **THEN** panes, chrome, overlays and the sample change without a restart, and rows are not queried again

#### Scenario: A role is missing from a Soft palette
- **WHEN** a Soft palette lacks a color role that its Standard theme defines
- **THEN** the contrast gate fails and names the theme and the role

#### Scenario: Existing users keep their look
- **WHEN** a settings file has no background choice
- **THEN** the Standard palette renders with its existing values

### Requirement: The accent color marks keyboard position and search matches
The accent SHALL color the active pane and tab edges, the current row, keyboard focus and search matches. It MUST NOT change selection, action buttons, progress, folder icons, file colors, network status, warnings or errors. Pressed controls and progress SHALL use the action role. Notices SHALL use a separate role that does not follow the accent. With the Brass accent, the desktop SHALL use the brass values declared in `tokens.css`. For any other accent it SHALL use the colors resolved by core and MUST NOT compute its own.

#### Scenario: Teal accent
- **WHEN** the accent is Teal
- **THEN** the active pane edge, current row, focus rings and search matches are teal, while selection, pressed buttons and the usage bar are blue and a slow-folder notice keeps its brass color

#### Scenario: The device changes while running
- **WHEN** System is saved, a custom accent is in use and the device changes from light to dark
- **THEN** the accent shown is the one resolved for the new theme, without a core request

#### Scenario: A new use of the accent is deliberate
- **WHEN** a stylesheet uses an accent role in a selector that is not on the reviewed list
- **THEN** the source test fails and names the selector
