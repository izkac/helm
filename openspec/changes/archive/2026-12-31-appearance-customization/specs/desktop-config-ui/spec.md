## MODIFIED Requirements

### Requirement: Visual appearance choices retain every supported setting
Appearance SHALL show four theme tiles in one group: Daylight for `light`, Dark, Night Quickthorn and System, wrapping on narrow windows. The System tile SHALL draw the light theme beside the chosen device-dark theme. Tiles SHALL reflect the chosen background and accent. The sample SHALL come first, followed by Theme, Background, Accent color, Density and Icon size. Active row, selected rows, hover, icon sets, folder color and folder tree SHALL be in a labeled group, Rows, icons and more, that is closed at first and keeps every existing control. Values SHALL persist through typed settings updates and the UI SHALL show only confirmed stored state as saved.

#### Scenario: Dark remains discoverable and selected
- **WHEN** stored theme is dark when Settings opens
- **THEN** its tile is visible and accurately selected without converting it to another theme.

#### Scenario: Appearance update is refused
- **WHEN** the settings store refuses a theme, background, accent, density or icon-size write
- **THEN** the prior committed value remains selected and the typed failure is visible; the footer does not claim success.

#### Scenario: Rapid appearance choices settle honestly
- **WHEN** several choices complete out of order
- **THEN** the controls and sample reflect the final committed settings, not a stale completion.

#### Scenario: Search reaches a setting in the closed group
- **WHEN** a user activates a search result for a setting inside Rows, icons and more
- **THEN** the group opens and that control receives visible focus

## ADDED Requirements

### Requirement: Background and device-dark choices
Appearance SHALL offer Background as Standard or Soft with one sentence explaining the effect. When System is the stored theme, it SHALL also offer which theme to use when the device is dark: Dark or Night Quickthorn. Both SHALL apply immediately, work with the keyboard, offer a reset to default and be found by Settings search under plain words including brightness, glare, contrast and night.

#### Scenario: Choosing Soft
- **WHEN** a user chooses Soft
- **THEN** the window, the sample and the theme tiles change together and the choice survives a restart

#### Scenario: Device choice is shown only when it matters
- **WHEN** the stored theme is Dark, Daylight or Night Quickthorn
- **THEN** the device-dark choice is not shown and its stored value is kept

### Requirement: Accent color choice with a custom color
Appearance SHALL offer the six named accents and a custom color as one keyboard-operable group, with each name available to assistive technology and the chosen name shown as text. Custom SHALL offer a color picker and a code field. Changing the picker SHALL preview the resolved color without saving; closing it or entering a valid code SHALL save. The control SHALL say when a color was made lighter or darker, or is close to the selection or warning colors. An invalid code SHALL be explained with an example, keep the user's text and leave the saved accent unchanged.

#### Scenario: Previewing a custom color
- **WHEN** a user moves through colors in the picker
- **THEN** the sample shows each resolved color, workspace panes do not change, and nothing is written until the choice is made

#### Scenario: Adjusted color
- **WHEN** a user enters `#ffff00` in Daylight
- **THEN** the accent is saved, a visible darker version is used, and the control says the color was darkened

#### Scenario: Invalid code
- **WHEN** a user enters `#12`
- **THEN** an example of a valid code is shown and the previous accent stays in use
