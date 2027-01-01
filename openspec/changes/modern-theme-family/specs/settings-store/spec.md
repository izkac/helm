## MODIFIED Requirements

### Requirement: Background, accent and device-dark preferences
The settings store SHALL support three optional fields in `[ui]`: `background` (`standard` | `modern`, default `standard`), `accent` (`brass` | `teal` | `green` | `violet` | `pink` | `graphite`, or a six-digit RGB color prefixed with #, default `brass`) and `system_dark_theme` (`dark` | `night-quickthorn`, default `dark`). Custom colors SHALL be stored in lowercase. An invalid value SHALL be refused with the key and a fix hint, and no field of that update SHALL be written. The file version SHALL remain `1`. `quickthorn-cli settings` SHALL read, preview with `--dry-run` and write each field, with `--json` output.

#### Scenario: Defaults for an existing profile
- **WHEN** a settings file without these fields is loaded
- **THEN** they are `standard`, `brass` and `dark`, and the file is not rewritten

#### Scenario: Choices persist
- **WHEN** Modern, `#2A9D8F` and `night-quickthorn` are saved and the store is reopened
- **THEN** they return as `modern`, `#2a9d8f` and `night-quickthorn`, and unrelated fields are unchanged

#### Scenario: Invalid accent
- **WHEN** `ui.accent` is set to `turquoise` or `#12345`
- **THEN** the update is refused naming `ui.accent`, the presets and the color format, and the stored value is unchanged

#### Scenario: An older Soft profile
- **WHEN** a settings file contains `background = "soft"`
- **THEN** the store SHALL expose Modern without writing on read and emit `modern` on the next save
