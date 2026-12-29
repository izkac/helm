# folder-lease Specification

## Purpose
Define `.quickthorn-lease.json`, the open versioned note any tool can write to say why a managed folder exists and how long to keep it, and the rules Quickthorn uses to trust it.

## Requirements

### Requirement: Lease file is an open versioned format

A lease SHALL be a UTF-8 JSON file named `.quickthorn-lease.json` in the folder it describes, at most 16 KiB, with a `schema` value of `quickthorn.lease/v1`. The fields `schema`, `kind`, `producer` and `created` SHALL be required. A JSON Schema for the format SHALL be published with Quickthorn's documentation.

#### Scenario: Minimal lease written by another tool

- **WHEN** a test runner without Quickthorn writes a lease with only the required fields
- **THEN** Quickthorn reports the folder with that kind and the kind's default retention

### Requirement: Unknown and invalid content fails safe

Quickthorn SHALL ignore and preserve unknown fields. A newer schema version, duplicate keys, a mistyped field or an oversized file SHALL make the lease invalid, and the report SHALL show the reason.

#### Scenario: Newer version

- **WHEN** a lease declares `quickthorn.lease/v2`
- **THEN** the folder is reported with an unsupported-version reason

#### Scenario: Unknown field preserved

- **WHEN** Quickthorn rewrites a lease that contains an unknown field
- **THEN** the field is still present afterwards

#### Scenario: Explicitly replace an invalid lease

- **WHEN** a managed folder contains an invalid or unreadable regular lease file
- **THEN** the report names the lease file, the problem and a fix
- **AND** adoption without `--replace` leaves the note intact
- **AND** adoption with `--replace` writes a fresh v1 note
- **AND** a dry run identifies the replacement and writes nothing

### Requirement: A lease is bound to its location

A lease SHALL be read only in a direct child of a managed root. Reading a lease SHALL NOT follow links. When present, the recorded path SHALL match the folder's canonical path, using the filesystem's case sensitivity. A lease without a path SHALL supply classification and effective retention and SHALL be reported as unbound. Quickthorn SHALL write the canonical path on creation and explicit adoption. Explicit adoption MAY bind an unbound or mismatched lease and SHALL preserve its unknown fields.

#### Scenario: Copied folder

- **WHEN** a folder with a lease is copied to another location in the root
- **THEN** the copy is reported with a path-mismatch reason

#### Scenario: Lease without a path

- **WHEN** a direct child has a valid lease with no recorded path
- **THEN** Quickthorn reports its kind and effective retention with an unbound note explaining that Quickthorn cannot tell whether the folder was copied

### Requirement: Retention is clamped

A lease's `retainUntil` SHALL be clamped between the effective keep time and the policy limit. The effective keep time SHALL use the shared default for the folder's type unless its managed location declares a keep time for that type. A lease `pin` SHALL protect the folder and SHALL be shown as a producer pin in the report.

#### Scenario: Excessive retention

- **WHEN** a lease asks for a retention beyond the policy limit
- **THEN** the report shows the policy limit as the effective retention and says it was clamped

#### Scenario: Location-specific keep time

- **WHEN** two managed locations contain folders of the same type and one location has its own keep time for that type
- **THEN** only matching folders in that location use the location's keep time as their lower retention bound
