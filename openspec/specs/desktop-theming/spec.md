# desktop-theming Specification

## Purpose
Define how the desktop applies themes, density, icon sets and visual feedback consistently so the workspace remains readable across different appearance preferences.

## Requirements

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

### Requirement: Motion budget — chrome yes, rows never

Transitions and animations SHALL appear only on chrome (tab strip, queue
strip, overlays, prompts, progress bar, empty-state entrances), SHALL run
≤200ms with an ease-out curve, and SHALL NOT target `.row` or anything
inside the virtualized window. Every animation SHALL degrade to instant
under `prefers-reduced-motion`.

#### Scenario: No motion on the scroll path

- **WHEN** the stylesheet is inspected
- **THEN** no `transition` or `animation` declaration applies to `.row` or
  its descendants

#### Scenario: Reduced motion is honored

- **WHEN** the OS requests reduced motion
- **THEN** all transitions and animations complete instantly while state
  indicators (progress bar, streaming marker) remain visible

#### Scenario: Scroll performance unaffected

- **WHEN** the `QUICKTHORN_UI_AUTORUN=1` acceptance run executes after the motion
  pass
- **THEN** frame percentiles are not materially worse than before it

### Requirement: The theme is reachable from the desktop window

Theme selection SHALL be reachable through desktop window input, not only through the headless
surface. A registered theme command with no binding and no picker leaves the desktop unable to
change theme at all, which is the gap this closes.

The applied theme SHALL continue to use the existing data-attribute mechanism, and a selection made
in the window SHALL persist through the same settings store any other surface reads.

#### Scenario: A desktop user can change theme without the CLI

- **WHEN** a theme is chosen from the desktop window
- **THEN** the shell re-renders in that theme and the choice is persisted

#### Scenario: The applied theme still comes from the data attribute

- **WHEN** a theme is applied from the window
- **THEN** it is applied by setting the root theme attribute, not by injecting per-component colours

### Requirement: Identity icon set — Phosphor regular
Desktop Settings SHALL offer independent file and toolbar choices of Outline, Linea, Offset, Prism, Solid and System. New profiles SHALL start with System files on Windows and Outline files elsewhere, with an Outline toolbar on every platform. System toolbar artwork and secondary interface glyphs SHALL use licensed Phosphor regular. Artwork SHALL use shared components and theme-aware colors. The user SHALL be able to preview, apply and reset preferences including folder color and native application icons. Core SHALL validate and persist preferences and expose them through CLI JSON and dry runs.

#### Scenario: Existing profile
- **WHEN** a settings file exists without icon preferences
- **THEN** both choices are Outline and native application icons are enabled

#### Scenario: Independent choices
- **WHEN** a user previews Prism files with Solid toolbar buttons and saves
- **THEN** both selections survive reopening while density and icon size stay unchanged

#### Scenario: Built-in Linea and Offset artwork
- **WHEN** a user selects Linea or Offset for files or the toolbar
- **THEN** the selected artwork is available without an import, any saved pack is preserved, and both file sets show PDF lettering in rows and tiles

#### Scenario: Importing file artwork
- **WHEN** a user selects a JSON pack of supported roles and bounded SVG paths
- **THEN** the preview shows those paths with Outline for missing roles, and invalid or active content cannot be saved

#### Scenario: Rows render Phosphor entry glyphs
- **WHEN** System artwork is pending or unavailable for a directory or file row
- **THEN** the row renders that entry's Outline artwork, and a symlink row its Phosphor link glyph, inside the configured clamped icon box without blocking listing

#### Scenario: One set everywhere
- **WHEN** frontend inline chrome glyph sources are inspected
- **THEN** they resolve through the shared toolbar renderer or licensed vendored Phosphor module, with ordinary System file artwork supplied by the bounded resolver and fallback catalog.

#### Scenario: Native color is retained
- **WHEN** the System icon theme resolves a colored type icon
- **THEN** the pane displays that artwork without flattening it to monochrome currentColor.

### Requirement: Row density modes
Following the September 7 2026 pane-redesign correction, the frontend SHALL support compact 22px, default 27px and comfortable 33px rows selected by data-density (absent means default). Density SHALL repick only row geometry; icon size SHALL remain the independent ui.icon_size axis, with small/medium/large 14/16/20px nominal icons clamped within the row. Path-strip glyphs SHALL use a separate chrome-icon token so listing icon size cannot inflate breadcrumbs. The virtualizer SHALL derive height from the token, remeasure on density changes and retain cursor visibility. Persisted density and icon size SHALL apply before first render.

#### Scenario: Density re-picks the row grid
- **WHEN** compact density is selected
- **THEN** rows and virtual window arithmetic use 22px while the independent icon-size choice remains unchanged.

#### Scenario: Runtime density change
- **WHEN** density changes while the shell is running
- **THEN** rows resize without restart and cursor visibility is retained.

#### Scenario: No duplicated row-height constant
- **WHEN** panel source is inspected
- **THEN** row height comes from the shared CSS token rather than a second JS literal.

#### Scenario: Large icons do not grow compact rows
- **WHEN** large icons are selected with compact density
- **THEN** icons clamp inside 22px rows without re-enumeration or column misalignment.

### Requirement: File colour slots are theme roles held to the text contrast floor
`tokens.css` SHALL define one `--file-color-<slot>` role for each of `red`, `orange`, `yellow`, `green`, `teal`, `blue`, `purple`, `pink` and `muted` in every theme block: base dark, Night Quickthorn, and both the explicit and system-mode light declarations, which SHALL remain identical. Slot values SHALL derive from the approved workspace-refresh palette, SHALL remain visually distinct from the cursor and selection roles, and SHALL meet 4.5:1 against `surface-base` and `row-hover` in every theme, enforced by the contrast gate. Components MUST NOT use literal colours for slots. The existing hidden-row opacity treatment and its exemptions SHALL remain unchanged and MUST NOT be broadened.

#### Scenario: Contrast gate covers every slot
- **WHEN** the contrast gate runs
- **THEN** each slot role is checked at 4.5:1 against `surface-base` and `row-hover` in dark, Night Quickthorn and light, and a failing slot fails the gate naming theme, slot, surface and ratio

#### Scenario: Light parity includes slots
- **WHEN** explicit light and system-mode light blocks are compared
- **THEN** they declare identical `--file-color-*` values

#### Scenario: Theme switch recolours without re-query
- **WHEN** the theme changes while coloured rows are displayed
- **THEN** the rows take the new theme's slot values through CSS with no window re-query and no row motion

### Requirement: Every theme has a Soft background
`tokens.css` SHALL provide a Soft palette for `light`, `dark` and `night-quickthorn`, selected by `data-background="soft"` on the root element. Soft SHALL be darker than Standard in Daylight and lighter than Standard in the dark themes. Each Soft palette SHALL put a darker frame around the listing and use a lighter raised panel. Daylight SHALL pair sand with deep blue-green controls, Dark evergreen with gold folder names and jade controls, and Night Quickthorn plum with violet selection and sky blue controls. Folder icons and action fills SHALL differ in hue from Standard. Soft SHALL define every color role its Standard theme defines. Standard palettes SHALL keep their existing values, except the Dark inactive cursor outline. The contrast gate SHALL check every Soft palette at 4.5:1 for text and 3:1 for non-text indicators, and the inactive cursor outline at 3:1 in all six palettes, with no exemptions. Native window frame colors that Quickthorn sets SHALL follow the chosen background.

#### Scenario: Reading and selecting files in Soft
- **WHEN** a Soft palette is active
- **THEN** Quick View and the full viewer keep the listing lightness for content, including text and hex
- **AND** syntax colors reach 4.5:1 on the reading surface and raised code blocks
- **AND** file type icons reach 3:1 on both active and inactive filled selections
- **AND** hovering a primary button changes its fill by at most 0.05 in OKLCH lightness

#### Scenario: Recognizing the dark Soft palettes without selected files
- **WHEN** Soft is active and no files are selected
- **THEN** Dark uses a continuous evergreen listing, gold folder names unless overridden by file colors or ignored status, and a warm gray reading page
- **AND** Night Quickthorn uses a plum listing with row dividers, an indigo reading page and a sky blue fill on the current tab of the active pane only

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
The accent SHALL color the active pane and tab edges, the current row, keyboard focus and search matches. It MUST NOT change selection, action buttons, progress, folder icons, file colors, network status, warnings or errors. Pressed controls SHALL use the action fill and progress SHALL use the action text color. Standard SHALL use the same color for both. Notices SHALL use a separate role that does not follow the accent. With the Brass accent, the desktop SHALL use the brass values declared in `tokens.css`. For any other accent it SHALL use the colors resolved by core and MUST NOT compute its own.

#### Scenario: Teal accent
- **WHEN** the accent is Teal
- **THEN** the active pane edge, current row, focus rings and search matches are teal, while selection, pressed buttons and the usage bar keep their palette colors and a slow-folder notice keeps its brass color

#### Scenario: The device changes while running
- **WHEN** System is saved, a custom accent is in use and the device changes from light to dark
- **THEN** the accent shown is the one resolved for the new theme, without a core request

#### Scenario: A new use of the accent is deliberate
- **WHEN** a stylesheet uses an accent role in a selector that is not on the reviewed list
- **THEN** the source test fails and names the selector
