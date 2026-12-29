# managed-project-rules Specification

## Purpose
Apply project-specific retention and exclusion rules to managed folders and monitored development output so that project protections survive discovery and cleanup.

## Requirements

### Requirement: Projects can only add protection

A project's `.quickthorn/managed.toml` SHALL be able to label folders inside the project with a kind, recommend profiles, lengthen retention and add `never_touch` patterns. It SHALL NOT enroll roots, shorten retention, authorise any action, set environment variables or name programs. Any disallowed or unknown key SHALL reject the whole file with diagnostics.

#### Scenario: Shorter retention requested

- **WHEN** a project file sets a retention shorter than the user's
- **THEN** the file is rejected and the user's retention applies

#### Scenario: Never touch

- **WHEN** a project marks `fixtures/golden` as `never_touch`
- **THEN** plans block that folder with a project-rule reason

### Requirement: Project rules are confined

Project rules SHALL use the `project-places` discovery and confinement: nearest file, bounded size, repo-relative literal paths without `..`, absolute paths or links. Rules SHALL apply only to folders inside configured roots, and the report SHALL name the project file for each rule it contributed.

#### Scenario: Path outside the project

- **WHEN** a project file labels `../other`
- **THEN** the file is rejected and nothing outside the project is affected

### Requirement: Approved observation scopes inherit project protections

Developer Storage SHALL apply the same confined, protection-only project rules within explicitly approved monitored directories as inside configured managed roots. Rules SHALL NOT enroll locations, authorize maintenance, shorten retention, invoke tools or change the environment. Unreadable, malformed or escaping rules SHALL block affected cleanup with a diagnostic.

#### Scenario: Protected generated fixture
- **WHEN** a project under a monitored directory marks a generated fixture as `never_touch`
- **THEN** both manual and automatic recovery preserve the fixture and identify the contributing rule

#### Scenario: Untrusted repository
- **WHEN** project rules request permission to delete another folder or run a command
- **THEN** Quickthorn rejects the rules and performs neither action
