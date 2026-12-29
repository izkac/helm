# file-color-rules Specification

## Purpose
Let users colour file names by ordered rules (name, kind, hidden, attributes, size, age). Core evaluates the rules once per listing window and returns a theme-owned semantic slot per row, so every frontend shows the same colours without extra I/O or raw RGB values.

## Requirements

### Requirement: Colour rules persist in a versioned, validated store
Quickthorn SHALL persist file colour rules in a typed TOML file named `file-colors.toml` in the platform data directory, with a top-level integer `version` (currently `1`) and an ordered array of `[[rule]]` tables. Each rule SHALL have a unique `id` (`[a-z0-9-]{1,40}`), a `name`, a `color` naming one palette slot, an optional `enabled` flag (default `true`), and optional conditions: `names` (whole-name globs), `extensions`, `kind` (`file`, `dir`, `symlink`), `hidden`, `readonly`, `system`, `executable`, `min_size`, `max_size`, `newer_than` and `older_than`. The schema SHALL live next to the loader in `quickthorn-core`, and a checked-in `file-colors.toml.example` SHALL document every field. A missing file SHALL mean no rules. The loader SHALL fail fast on malformed TOML, an unknown version, an unknown field, a wrong type, an invalid value, a duplicate id, an empty size or age range, an age below 1 minute or above 3650 days, a rule without conditions that is not the last rule, or a file over the documented limits (64 KiB, 128 rules, 256 name patterns, 255 characters per pattern). Its error SHALL name the file, the rule index and id, the field, and a fix. Saves SHALL be atomic and SHALL be refused with a typed conflict when the file changed on disk since the revision the caller edited.

#### Scenario: Missing file means no colours
- **WHEN** `file-colors.toml` does not exist
- **THEN** loading succeeds with an empty rule set and every window row reports no file colour

#### Scenario: Invalid rule fails fast with a fix
- **WHEN** a rule declares `color = "crimson"`
- **THEN** loading fails with an error naming the file, the rule index and id, the `color` field, and the list of valid slots, and no rules from that file are applied

#### Scenario: Empty age range is refused
- **WHEN** a rule declares `newer_than = "1h"` and `older_than = "2h"`
- **THEN** validation fails naming both fields and stating that no age can satisfy them

#### Scenario: Concurrent edit is not overwritten
- **WHEN** a caller saves rules with a revision older than the file now on disk
- **THEN** the save is refused with a typed conflict and the file on disk is unchanged

#### Scenario: Example file loads
- **WHEN** the checked-in `file-colors.toml.example` is loaded by the production loader
- **THEN** it loads without errors

### Requirement: The first enabled matching rule decides a row's colour
For a content row, core SHALL evaluate enabled rules in file order and SHALL report the slot and id of the first rule whose conditions all hold, or no colour when none holds. The name condition SHALL hold when any `names` glob or any `extensions` entry matches. Globs SHALL match the whole display name case-insensitively with `*` and `?`, and a pattern without wildcards SHALL match the exact name case-insensitively. Extensions SHALL compare against the suffix after the last non-leading dot, case-insensitively. `kind` SHALL compare the entry's own kind, so a symlink to a directory is `symlink`. Size conditions SHALL hold only for file rows (`min_size` inclusive, `max_size` exclusive). An attribute condition SHALL hold only when the entry's attribute is known and equal; an unknown attribute SHALL fail both `true` and `false` conditions. The parent entry SHALL never be coloured.

#### Scenario: Order decides between overlapping rules
- **WHEN** rule `big` (`min_size = "1 GiB"`, `red`) precedes rule `archives` (`extensions = ["zip"]`, `orange`) and a 2 GiB `backup.zip` is listed
- **THEN** the row reports slot `red` with rule id `big`, and a 1 MiB `small.zip` reports `orange` with rule id `archives`

#### Scenario: Disabled rules are skipped
- **WHEN** the first matching rule has `enabled = false`
- **THEN** the next enabled matching rule decides the colour

#### Scenario: Unknown attribute never matches
- **WHEN** a rule requires `executable = false` and an entry's executable attribute is unknown
- **THEN** that rule does not match the entry

#### Scenario: Size rules ignore directories
- **WHEN** a rule has only `min_size = "0 B"` and the window contains a directory and a file
- **THEN** only the file row is coloured by that rule

### Requirement: Rule evaluation is bounded by the returned window and adds no I/O
Core SHALL evaluate colour rules only while it builds a window result, only for the content rows it returns, and only from metadata the listing already holds. Evaluation MUST NOT call a provider, open or stat a file, or run during enumeration, sorting, filtering or watch patching. The number of rule-set evaluations per window SHALL equal the number of returned content rows, independent of directory size. A `quickthorn-cli bench` case SHALL measure a 200-row window against the largest valid rule set, with its budget recorded in `docs/benchmarks.md`.

#### Scenario: Large and small directories cost the same
- **WHEN** a window of 50 rows is requested over a 100,000-entry FakeVfs listing and over a 60-entry listing with the same rules
- **THEN** the test-visible evaluation counter increases by exactly the number of returned content rows in both cases

#### Scenario: Evaluation performs no provider calls
- **WHEN** windows are requested with colour rules that use names, sizes, ages and attributes over a FakeVfs listing
- **THEN** the FakeVfs call log records no provider call beyond those the listing made without rules

#### Scenario: Sorting does not evaluate rules
- **WHEN** the sort key changes on a 100,000-entry listing with rules loaded
- **THEN** the evaluation counter does not change until a window is requested

### Requirement: Age conditions use one wall-clock sample and report a recheck time
Core SHALL compute age as the wall-clock time sampled once per window query minus the entry's mtime, clamped to zero for future mtimes. An entry without an mtime SHALL fail every age condition. `newer_than` SHALL hold when age is below the value, and `older_than` SHALL hold when age is at least the value. When any returned row's colour could change through an age boundary, the window SHALL report `file_colors_recheck_at`. This is the earliest such boundary, rounded up to the next whole minute. Otherwise the field SHALL be absent. Core MUST NOT start a timer of its own for colour refresh.

#### Scenario: A file ages out of a recent rule
- **WHEN** a rule has `newer_than = "1h"`, a file's mtime is 59 minutes before the stepped test clock, and a window is requested
- **THEN** the row reports the rule's slot and `file_colors_recheck_at` equals the mtime plus one hour, rounded up to the minute; after stepping the clock past that time, the next window reports no colour from that rule

#### Scenario: No age rules, no recheck
- **WHEN** only name and size rules are loaded
- **THEN** windows never carry `file_colors_recheck_at`

#### Scenario: Future mtime counts as new
- **WHEN** an entry's mtime is after the sampled clock
- **THEN** its age is treated as zero, so `newer_than` conditions hold and `older_than` conditions do not

### Requirement: A broken rules file never blocks browsing or resets silently
When `file-colors.toml` fails to load, core SHALL continue with no colour rules, SHALL report the failure (path and message) through the rules query, and SHALL refuse to save over the file unless the caller explicitly asks to replace it. Listing, navigation and every other setting SHALL be unaffected.

#### Scenario: Malformed file
- **WHEN** `file-colors.toml` contains invalid TOML and a directory is listed
- **THEN** the listing succeeds without colours, the rules query reports `load_failed` with the parse problem, and the file on disk is unchanged

#### Scenario: Explicit replace
- **WHEN** the caller saves a valid rule set with the explicit replace flag while the status is `load_failed`
- **THEN** the new file is written atomically and the status becomes `loaded`

### Requirement: Colour rules are drivable headless
`quickthorn-cli` SHALL manage colour rules through core with `colors list`, `colors add`, `colors edit <id>`, `colors move <id> --to <position>`, `colors enable <id>`, `colors disable <id>`, `colors remove <id>`, `colors reset`, `colors check <file>` and `colors preview <dir>`. Every subcommand SHALL accept `--json` and `--file-colors-store <path>`. Every writing subcommand SHALL accept `--dry-run`, which prints the resulting change and validation without writing. `colors preview` SHALL list a bounded window (`--offset`, `--len` ≤ 200) of a real directory with each row's slot and rule id, optionally for a draft rules file, without writing anything. Errors SHALL use the same validation messages as the loader.

#### Scenario: Add with dry run writes nothing
- **WHEN** `quickthorn-cli colors add --name Archives --color orange --extensions zip,7z --dry-run --json` runs against a store
- **THEN** the JSON reports the would-be rule list and revision, and the store file is unchanged

#### Scenario: Preview shows the real effect
- **WHEN** `quickthorn-cli colors preview <dir> --json` runs over a directory containing `a.zip` and `b.txt` with an archives rule stored
- **THEN** the JSON row for `a.zip` reports slot `orange` and the archives rule id, and `b.txt` reports no colour

#### Scenario: Invalid edit is refused with the loader's message
- **WHEN** `quickthorn-cli colors edit archives --newer-than 10s` runs
- **THEN** it fails naming `newer_than`, stating the minimum of 1 minute, and writes nothing
