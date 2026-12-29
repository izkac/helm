# tool-profiles Specification

## Purpose
Describe how a tool uses folders as data only: environment variables that resolve inside managed locations and advisory folder labels, bundled or supplied by the user.

## Requirements

### Requirement: Profiles are data

A tool profile SHALL be a versioned TOML file with an id, optional detection file names, environment values and folder labels. Users SHALL be able to add a profile or replace a bundled one by id without a Quickthorn release. Only profiles the user activates SHALL contribute environment values.

#### Scenario: User adds a tool

- **WHEN** the user saves a `gradle` profile in `profiles/gradle.toml` and activates it
- **THEN** `managed env` includes its `GRADLE_USER_HOME` value under the caches root

#### Scenario: Inactive profile

- **WHEN** a profile is present but not activated
- **THEN** it adds no environment values

### Requirement: Profiles cannot run anything or escape roots

Profiles SHALL NOT contain programs, arguments or hooks; unknown keys SHALL reject the profile. Templates SHALL use only `{scratch}`, `{caches}`, `{tmp}`, `{repo}` and `{worktree_hash}`. A profile whose expanded path leaves its managed root, or that sets a reserved variable, SHALL be rejected with a reason.

#### Scenario: Escaping path

- **WHEN** a profile maps a variable to `{caches}/../outside`
- **THEN** the profile is rejected and the reason names the variable

#### Scenario: Program key

- **WHEN** a profile contains a `program` key
- **THEN** the profile is rejected as having an unknown key

### Requirement: Profiles are managed from the CLI

`quickthorn-cli managed profiles list` SHALL show every available profile with its description, whether it is active and whether its tool was detected in the given folder. With `--repo`, it SHALL show the profile's advisory folder labels with resolved paths, kinds and existence. These labels SHALL grant no authority over folders. `enable` and `disable` SHALL change the active list with `--json` and `--dry-run` support.

#### Scenario: Enable a detected tool

- **WHEN** the user lists profiles in a Cargo project and enables `cargo`
- **THEN** the list marks `cargo` as detected, and after enabling it the next `managed env` includes its variables

#### Scenario: Advisory folder label

- **WHEN** a listed profile labels a folder below the given repository
- **THEN** the list shows its resolved path, kind and whether the folder exists as advisory information
