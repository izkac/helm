## ADDED Requirements

### Requirement: Viewer shows JSON Lines records

The viewer SHALL offer a record mode for JSON Lines files that steps through one record at a time, shows it formatted with foldable levels, and copies a selected field's path. Parsing SHALL be limited to the current record and bounded in size and depth. A malformed or oversized record SHALL be shown raw with its reason and SHALL NOT affect other records.

#### Scenario: Step through records

- **WHEN** the user opens a `.jsonl` file in record mode and moves to the next record
- **THEN** the viewer shows the next line's record formatted

#### Scenario: Malformed record

- **WHEN** a line is not valid JSON
- **THEN** that record shows its raw text and parse error, and the next record displays normally

#### Scenario: Copy field path

- **WHEN** the user selects the `host` field inside `request.headers`
- **THEN** Quickthorn copies `request.headers.host`
