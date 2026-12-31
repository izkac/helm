## ADDED Requirements

### Requirement: Core resolves accent colors for every frontend
Core SHALL resolve an accent for a given background into concrete RGB colors for each explicit theme. Text roles SHALL meet 4.5:1 and edge and outline roles 3:1 against that theme's base, raised and sunken surfaces, except that Brass SHALL keep the approved `tokens.css` values. Core SHALL keep the requested hue, report whether the color was made lighter or darker, and report whether it is close to the selection color or to the warning and error colors. The settings snapshot SHALL carry the resolved colors for the stored accent and background. A read-only query SHALL resolve any accent without saving it. The surface colors core uses SHALL be verified against `tokens.css`. `quickthorn-cli settings accents` SHALL print the resolved colors, with `--json`.

#### Scenario: Unreadable custom color
- **WHEN** `#ffff00` is resolved for Daylight
- **THEN** each role meets its contrast floor and the result says the color was made darker

#### Scenario: Preview does not save
- **WHEN** a custom accent is resolved through the query or `settings accents`
- **THEN** the settings file and the stored accent are unchanged

#### Scenario: Color close to selection
- **WHEN** a blue near the selection color is resolved
- **THEN** it is allowed and reported as close to the selection color

#### Scenario: Older snapshot
- **WHEN** a client reads a settings snapshot written before these fields existed
- **THEN** it decodes with the Standard background and Brass accent
