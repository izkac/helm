## ADDED Requirements

### Requirement: Cloud storage settings are typed, optional and off by default
The settings store SHALL carry an optional `[cloud]` section with `rclone` (boolean, default false), `rclone_program` (optional path to the rclone program, default: search `PATH`) and `rclone_config` (optional path to an rclone configuration file, default: rclone's own default). Settings files without the section SHALL load unchanged. Validation SHALL reject a set path that does not exist or is not a file, and the message SHALL name the problem and its fix. All three settings SHALL be readable and writable through `quickthorn-cli` with `--json` output and a dry run, and reachable from desktop and TUI Settings under "Cloud storage" with the labels "Use rclone for cloud storage", "rclone program" and "rclone configuration file". The description of the first setting SHALL say that turning it on lets Quickthorn run the user's rclone program, which sends data to the cloud services the user configured.

#### Scenario: Absent section means off
- **WHEN** a settings file without `[cloud]` is loaded
- **THEN** `cloud.rclone` reads false and no rclone process is started

#### Scenario: Dry run shows the change
- **WHEN** `quickthorn-cli settings set cloud.rclone true --dry-run --json` runs
- **THEN** the output shows the old and new value with the description, and the settings file is unchanged

#### Scenario: Bad program path is refused with a fix
- **WHEN** `cloud.rclone_program` is set to a path that does not exist
- **THEN** the store rejects it with a message naming the missing path and asking for the rclone program's location
