# update-check Specification

## Purpose
Tell the user when a newer Quickthorn has been released, without tracking them and without installing anything (ADR-0228).
## Requirements
### Requirement: Automatic check
With `updates.check` on, the desktop app SHALL ask GitHub for the latest published release shortly after startup and again while it keeps running, at most once in 24 hours across restarts. A failure to reach GitHub SHALL NOT count as asked and SHALL be silent. With the setting off, unreadable settings, or no place to remember the time, the app SHALL NOT contact GitHub by itself. The check SHALL NOT delay startup or hold the workspace lock.

#### Scenario: Once a day
- **WHEN** the app was answered less than 24 hours ago and starts again
- **THEN** it shows a known newer version without contacting GitHub

#### Scenario: Switched off
- **WHEN** `updates.check` is `false`
- **THEN** no request is sent and no note is shown

### Requirement: The request identifies nobody
The request SHALL carry the product name and no version, system, account or identifier. Only a `major.minor.patch` version SHALL be taken from the answer, and the release page address SHALL be built from it.

#### Scenario: An unexpected answer
- **WHEN** the answer names no such version
- **THEN** nothing is announced, and a check the user asked for says so

### Requirement: Note about a newer version
The desktop SHALL show a newer version in the status bar with **What's new**, **Skip this version** and **Dismiss**, without taking the keyboard focus. What's new SHALL open the release page in the web browser. A skipped version SHALL stay quiet across restarts until a later one is released. A dismissed one SHALL stay quiet until the next start. Nothing SHALL be downloaded or installed.

#### Scenario: Skipping
- **WHEN** the user skips 0.9.4 and 0.9.5 is released later
- **THEN** 0.9.4 is not announced again and 0.9.5 is

### Requirement: Check on request
`ui.check_updates`, **Check now** in Settings and `quickthorn-cli updates check` SHALL ask GitHub whatever `updates.check` says, and SHALL report a newer version, no newer version, or the reason there is no answer. The terminal UI SHALL refuse the command and name the CLI one.

#### Scenario: Nothing new
- **WHEN** the running version is the latest
- **THEN** the user is told it is up to date
