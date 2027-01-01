## REMOVED Requirements

### Requirement: Background and device-dark choices
**Reason**: The Modern workspace family replaces Soft.
**Migration**: Load the old `soft` preference as `modern`, keeping the theme slot and accent.

## ADDED Requirements

### Requirement: Style and device-dark choices
Appearance SHALL offer Style as Standard or Modern above the theme choices with one sentence explaining the effect. When System is the stored theme, it SHALL also offer which theme to use when the device is dark: Dark or Night Quickthorn for Standard, Carbon or Harbor for Modern. The light theme SHALL be Daylight for Standard and Porcelain for Modern. The toolbar SHALL use the same names. Both SHALL apply immediately, work with the keyboard, offer a reset to default and be found by Settings search under plain words including brightness, glare, contrast and night.

#### Scenario: Choosing Modern
- **WHEN** a user chooses Modern
- **THEN** the window, the sample and the theme tiles change together and the choice survives a restart

#### Scenario: Device choice is shown only when it matters
- **WHEN** the stored theme is an explicit theme
- **THEN** the device-dark choice is not shown and its stored value is kept
