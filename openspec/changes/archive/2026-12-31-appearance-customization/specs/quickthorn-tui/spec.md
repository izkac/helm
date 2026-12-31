## MODIFIED Requirements

### Requirement: Terminal cursor and selection remain independent
Every listing SHALL reserve independent cursor and selection markers. The active cursor SHALL use a marker in the chosen accent, brass by default, in the explicit refresh palettes, and selected rows SHALL use a distinct selection fill with readable text. An inactive cursor SHALL remain identifiable without appearing active. All combinations SHALL retain meaning in System, named ANSI and colorless rendering. Explicit RGB Daylight and Night roles SHALL derive from finalized desktop semantic colors through tested mappings; existing theme IDs and System terminal-owned colors SHALL be preserved.

#### Scenario: Cursor lands on a selected file
- **WHEN** the core cursor moves onto a selected row and later the other pane becomes active
- **THEN** both markers remain visible, selection remains selected, and only the cursor's active treatment changes

#### Scenario: Plain terminal has no special glyph support
- **WHEN** truecolor or box-drawing support is unavailable
- **THEN** the TUI remains operable with named colors and ASCII markers without requiring a special font, mouse or graphics protocol

## ADDED Requirements

### Requirement: The terminal follows Background and Accent
With 24-bit color, the terminal SHALL draw Daylight, Dark and Night Quickthorn with their Soft roles when Background is Soft, derived from the desktop palettes through tested mappings. The active pane border and cursor marker SHALL use the accent resolved by core. Warnings, failures and selection MUST NOT follow the accent. Without 24-bit color, a named accent SHALL map to the nearest named terminal color, and a custom accent or Soft SHALL leave the theme's colors unchanged. System SHALL keep the terminal's own colors. With the default choices, output SHALL be unchanged. Terminal Settings SHALL let the user choose Background, a named or custom accent, and the device-dark theme, and SHALL state where a choice has no effect in the terminal.

#### Scenario: Soft with 24-bit color
- **WHEN** COLORTERM advertises 24-bit color, the theme is `night-quickthorn` and Background is Soft
- **THEN** surfaces and text use the Soft Night roles and the active pane border uses the resolved accent

#### Scenario: Limited color
- **WHEN** 24-bit color is not advertised and the accent is Teal with a Soft background
- **THEN** the active border uses a named color, no RGB sequence is sent, and the surfaces stay as they were

#### Scenario: Warning under another accent
- **WHEN** the accent is Teal
- **THEN** warnings keep their warning color

#### Scenario: Editing from the terminal
- **WHEN** a user chooses Soft and enters a custom accent in terminal Settings
- **THEN** both are saved to the shared settings and the desktop shows them the next time it reads settings
