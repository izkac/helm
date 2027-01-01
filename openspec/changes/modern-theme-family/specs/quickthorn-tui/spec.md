## REMOVED Requirements

### Requirement: The terminal follows Background and Accent
**Reason**: The Modern workspace family replaces Soft.
**Migration**: Load the old `soft` preference as `modern`, keeping the theme slot and accent.

## ADDED Requirements

### Requirement: The terminal follows Style and Accent
With 24-bit color, the terminal SHALL draw Porcelain, Carbon and Harbor when Style is Modern, derived from the desktop palettes through tested mappings. The active pane border and cursor marker SHALL use the accent resolved by core. Warnings, failures and selection MUST NOT follow the accent. Without 24-bit color, a named accent SHALL map to the nearest named terminal color, and a custom accent or Modern SHALL leave the theme's colors unchanged. System SHALL keep the terminal's own colors. With the default choices, output SHALL be unchanged. Terminal Settings SHALL let the user choose Style, a named or custom accent, and the device-dark theme, and SHALL state where a choice has no effect in the terminal.

#### Scenario: Modern with 24-bit color
- **WHEN** COLORTERM advertises 24-bit color, the theme is `night-quickthorn` and Style is Modern
- **THEN** the listing uses Harbor slate, folders use light blue, selection uses teal and the active pane border uses the resolved accent

#### Scenario: Limited color
- **WHEN** 24-bit color is not advertised and the accent is Teal with a Modern background
- **THEN** the active border uses a named color, no RGB sequence is sent, and the surfaces stay as they were

#### Scenario: Warning under another accent
- **WHEN** the accent is Teal
- **THEN** warnings keep their warning color

#### Scenario: Editing from the terminal
- **WHEN** a user chooses Modern and enters a custom accent in terminal Settings
- **THEN** both are saved to the shared settings and the desktop shows them the next time it reads settings
