## REMOVED Requirements

### Requirement: Every theme has a Soft background
**Reason**: The Modern workspace family replaces Soft.
**Migration**: Load the old `soft` preference as `modern`, keeping the theme slot and accent.

## ADDED Requirements

### Requirement: Modern workspace family
`tokens.css` SHALL provide a Modern palette for `light`, `dark` and `night-quickthorn`, selected by `data-background="modern"` on the root element. Modern SHALL retain the existing file row count, shortcuts and dual panes at every density. Each Modern palette SHALL define every color role its Standard theme defines. Standard palettes SHALL keep their existing values, including the Dark inactive cursor outline. The contrast gate SHALL check every Modern palette at 4.5:1 for text and 3:1 for non-text indicators, and the inactive cursor outline at 3:1 in all six palettes, with no exemptions. Native window frame colors that Quickthorn sets SHALL follow the chosen background.

#### Scenario: Reading and selecting files in Modern
- **WHEN** a Modern palette is active
- **THEN** Quick View and the full viewer keep the listing lightness for content, including text and hex
- **AND** syntax colors reach 4.5:1 on the reading surface and raised code blocks
- **AND** file type icons reach 3:1 on both active and inactive filled selections
- **AND** hovering a primary button changes its fill by at most 0.05 in OKLCH lightness

#### Scenario: The approved Modern workspaces
- **WHEN** Modern is active
- **THEN** Porcelain uses cobalt tabs and alternating rows, Carbon uses a flat ruled list and square tabs, and Harbor uses rounded panes with inset paths
- **AND** the default cursors are respectively an outline, a left bar and a pale row with dark ink
- **AND** selections remain distinct from the cursor and explicit appearance choices are respected

#### Scenario: Modern applies live
- **WHEN** the user chooses Modern
- **THEN** panes, chrome, overlays and the sample change without a restart, and rows are not queried again

#### Scenario: A role is missing from a Modern palette
- **WHEN** a Modern palette lacks a color role that its Standard theme defines
- **THEN** the contrast gate fails and names the theme and the role

#### Scenario: Existing users keep their look
- **WHEN** a settings file has no background choice
- **THEN** the Standard palette renders with its existing values

## MODIFIED Requirements

### Requirement: The accent color marks keyboard position and search matches
The accent SHALL color the active pane and tab edges, the current row, keyboard focus and search matches. It MUST NOT change selection, action buttons, progress, folder icons, file colors, network status, warnings or errors. Pressed controls SHALL use the action fill and progress SHALL use the action text color. Standard SHALL use the same color for both. Notices SHALL use a separate role that does not follow the accent. With the Brass accent, the desktop SHALL use the theme default values declared in `tokens.css`. For any other accent it SHALL use the colors resolved by core and MUST NOT compute its own.

#### Scenario: Teal accent
- **WHEN** the accent is Teal
- **THEN** the active pane edge, current row, focus rings and search matches are teal, while selection, pressed buttons and the usage bar keep their palette colors and a slow-folder notice keeps its theme color

#### Scenario: The device changes while running
- **WHEN** System is saved, a custom accent is in use and the device changes from light to dark
- **THEN** the accent shown is the one resolved for the new theme, without a core request

#### Scenario: A new use of the accent is deliberate
- **WHEN** a stylesheet uses an accent role in a selector that is not on the reviewed list
- **THEN** the source test fails and names the selector
