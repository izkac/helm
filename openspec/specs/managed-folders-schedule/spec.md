# managed-folders-schedule Specification

## Purpose
Schedule daily managed-folder maintenance and independent free-space checks for the current user. Show when either task needs repair.

## Requirements

### Requirement: Scheduling is explicit and user-level

Quickthorn SHALL install a scheduled task only when the user runs `managed schedule install`, as the current user, using the operating system's scheduler, with overlapping runs prevented. `managed schedule print` SHALL show the task without installing it, and `remove` SHALL remove only Quickthorn's own task.

#### Scenario: Print only

- **WHEN** the user runs `managed schedule print`
- **THEN** Quickthorn shows the scheduler definition and installs nothing

### Requirement: Scheduled runs only report by default

A scheduled run SHALL write a report and SHALL NOT move or delete anything unless the root opts in. With `auto_quarantine`, it SHALL quarantine only folders whose lease records an end time and that pass every check. With `auto_purge`, it SHALL purge only quarantined folders older than `quarantine_days`.

#### Scenario: Default policy

- **WHEN** a scheduled run finds expired folders in a root without opt-in
- **THEN** it writes the report and changes nothing

#### Scenario: Open session

- **WHEN** `auto_quarantine` is on and an expired session has no end time
- **THEN** the session is not moved and the report says it is still open

### Requirement: Quickthorn shows the last report at startup

Desktop and TUI SHALL show a notice from the last scheduled report with the number of folders ready to quarantine, their size, and any low-free-space warning.

#### Scenario: Low disk

- **WHEN** a root's volume is below its warning threshold in the last report
- **THEN** the startup notice shows the warning with the free space

### Requirement: Automatic options explain their consequences

Explicit legacy daily scheduling and automatic set-aside and delete options SHALL remain available through the managed CLI with explanations and reviewed confirmation. Legacy review in Settings SHALL identify active schedules and their consequences and offer targeted retirement. New Developer Storage setup SHALL NOT expose daily policy editors. Enabling a legacy automatic option SHALL require an installed daily check and confirmation.

#### Scenario: Enable automatic set-aside
- **WHEN** a user enables automatic set-aside for a legacy location through the CLI
- **THEN** Quickthorn states which folders it will move and when, and saves only after confirmation with an installed daily check

#### Scenario: Existing daily check
- **WHEN** protection is enabled alongside a daily task
- **THEN** Quickthorn discloses the existing effects separately and leaves the task unchanged

### Requirement: Protection runs independently of daily quarantine

With explicit enablement Quickthorn SHALL install and verify a distinct user-level check that runs at least every five minutes while the scheduler is available, even with both UIs closed. It SHALL also evaluate protection at startup and around participating jobs. Overlapping checks SHALL coordinate per volume. The existing daily task, reports and legacy opt-ins SHALL retain their original scope.

#### Scenario: Healthy steady state
- **WHEN** a scheduled check sees ample headroom with a fresh inventory and no maintenance due
- **THEN** it records health without walking project trees or creating a temporary session

#### Scenario: Broken setup
- **WHEN** installation fails, the task disappears, its command is stale or checks stop succeeding
- **THEN** Quickthorn identifies the affected drive and missing coverage, shows the last successful check if any and offers a reviewed repair without claiming healthy protection

#### Scenario: Repair with a recreated folder
- **WHEN** the schedule needs repair and a watched folder was deleted and created again
- **THEN** repair restores the schedule and that folder stays excluded from scans and cleanup until the user confirms it

#### Scenario: Independent disablement
- **WHEN** protection is turned off on a machine with an existing daily check
- **THEN** only the protection task is removed and the previous daily configuration still operates as before

### Requirement: Space checks have independent health

Quickthorn SHALL measure space and outstanding commitments by physical volume before any inventory walk and publish the result independently of inventory completion. It SHALL keep measurement time, last complete inventory, pending coverage, actual failures and cleanup outcomes distinct. It SHALL keep normal inventory slices shorter than the five-minute cadence and coordinate simultaneous startup, scheduled, manual and job requests without overlapping destructive work. Contention SHALL return current activity without logging a false background failure or clearing a genuine failure. Failed measurements SHALL identify the affected volume and retain the age of the last valid reading.

#### Scenario: Seven-minute inventory
- **WHEN** a full inventory would take seven minutes and a second five-minute check falls due before it is complete
- **THEN** both checks publish fresh measurements for available volumes independently of the unfinished inventory
- **AND** the UI reports progress without claiming full coverage or waiting for the first successful space check

#### Scenario: Desktop opens during a scheduled check
- **WHEN** startup or another client encounters work already running
- **THEN** it reports the active work without starting a competing walk or publishing a background error
- **AND** participating jobs can still request admission against fresh free space

#### Scenario: Shortfall during partial inventory
- **WHEN** one drive falls below its goal during an incomplete scan and another drive is healthy
- **THEN** Quickthorn prioritizes the affected drive, revalidates known candidates with current permissions and reports the remaining deficit and gaps
- **AND** the other drive retains an independent reading and is not cleaned for that shortfall

#### Scenario: One drive is offline
- **WHEN** one configured volume cannot be measured
- **THEN** its reading is labelled unavailable or stale and its cleanup is suspended while other volumes continue
