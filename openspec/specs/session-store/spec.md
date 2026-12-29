# session-store Specification

## Purpose
TBD - created by archiving change phase-2b-ii-session-restore. Update Purpose after archive.

## Requirements

### Requirement: Session persists in a versioned, human-readable store

Quickthorn SHALL persist workspace session state in a typed TOML file named
`session.toml` at the platform data directory (the same root
`settings.toml` and `connections.toml` use). The file SHALL carry a
top-level integer `version` (`2` for typed routes; legacy `1` remains readable) and SHALL record:

- `active_side` (`"left" | "right"`)
- optional `quick_view_enabled` (`bool`; absent means disabled)
- per pane: ordered tab list and `active_tab` index
- per tab: typed `route` (File, Network or Server); File carries its VPath and trustworthy remote endpoint/relative-path identity when known; optional `cursor_name` (basename),
  `selected_names` (basename list), `history_back` and `history_forward`
  (bounded typed-route lists)

The schema SHALL live next to the loader in `quickthorn-core`. Cursor and
selection MUST be stored as basenames, not `EntryId`s. Legacy v1 paths/history SHALL migrate to File routes, preserving optional sort/hidden preferences and all other existing state. No remote identity SHALL be guessed from a friendly label. New route parameters SHALL contain no secrets; unknown route kinds and versions SHALL fail typed rather than being coerced to local paths.

#### Scenario: Round trip preserves structure

- **WHEN** a session with two tabs on the left, one on the right, active
  side right, cursor and selection names, and non-empty history stacks is
  saved and loaded again
- **THEN** all of those fields come back exactly

#### Scenario: First flush creates the file

- **WHEN** no `session.toml` exists and a session flush runs
- **THEN** the file is created with `version = 2` and the captured fields

#### Scenario: Quick-view enablement round-trips

- **WHEN** a session is saved while quick view is enabled and loaded again
- **THEN** the loaded session reports quick view enabled

#### Scenario: A session file without the quick-view field loads disabled

- **WHEN** a session file with no `quick_view_enabled` key is loaded
- **THEN** the session loads without error and quick view is disabled

### Requirement: Load absence is defaults; corrupt load is typed; boot stays open

The loader SHALL treat a missing file as defaults (both panes on the safe
local root, one tab each, active side left, empty cursor/selection/history).
It SHALL return a typed error naming the problem when the file is malformed
TOML, has an unknown `version`, or has a field of the wrong type. Workspace
boot that uses the store for restore MUST still succeed when the loader
errors: it SHALL fall back to defaults and surface the reason rather than
aborting open. Fields that are absent SHALL take their defaults.

#### Scenario: Missing file yields defaults

- **WHEN** `session.toml` does not exist
- **THEN** loading succeeds with default dual-pane session state

#### Scenario: Malformed file returns a typed error

- **WHEN** `session.toml` contains invalid TOML
- **THEN** the loader returns an error naming the file and parse problem

#### Scenario: Boot with corrupt store still opens

- **WHEN** workspace open is asked to restore from a corrupt `session.toml`
- **THEN** the workspace opens on defaults and the corruption reason is
  surfaced (not silent reset without notice, and not a refused startup)

### Requirement: Saves are atomic

Saving the session SHALL write to a temporary file and rename it over the
target, so a crash mid-save cannot leave a truncated `session.toml`.

#### Scenario: Crash-safe save

- **WHEN** a save is interrupted
- **THEN** the previous complete file or the new complete file is on disk,
  never a partial one

### Requirement: Session store is drivable headless

Every session load, query, and flush SHALL be possible through `quickthorn-cli`
without a running desktop shell (P2). The CLI SHALL accept an injectable
`--session-store` path on the workspace entry point. Without it, the CLI
workspace SHALL start both panes at `--root` and SHALL NOT read or write
`data_dir()/session.toml`. When a given session file reopens a pane outside
`--root`, the CLI SHALL say so on stderr.

#### Scenario: A script gets the root it asked for

- **WHEN** `data_dir()/session.toml` holds other folders and `quickthorn-cli
  workspace --root DIR` runs without `--session-store`
- **THEN** both panes show `DIR` and the saved file is unchanged

#### Scenario: Flush and restore via CLI

- **WHEN** `quickthorn-cli workspace` opens with a temp `--session-store`, mutates
  panes/tabs/cursor/selection/history, flushes, exits, and reopens with the
  same store
- **THEN** the restored session matches the flushed snapshot for those fields

### Requirement: A persisted tab records its sort and hidden-entry visibility

The session store SHALL persist, per tab, the sort key and direction and whether hidden entries are
shown, and SHALL apply them when that tab is restored.

This is what makes "a restored tab keeps the state it was saved with" true rather than vacuous:
without these fields a restored tab has nothing to restore from and silently reverts to the table
default, so a configured panel default appears to work once and then breaks on the next start.

Applying them on restore SHALL NOT change the rule that configured defaults apply to tabs being
*created* and never retroactively to a tab already open.

#### Scenario: A tab's sort survives a restart

- **WHEN** a tab's sort is changed, the session is saved, and the session is restored
- **THEN** that tab is sorted the way it was saved, even when the configured default differs

#### Scenario: A tab's hidden-entry visibility survives a restart

- **WHEN** hidden entries are shown in a tab, the session is saved, and the session is restored
- **THEN** that tab still shows hidden entries

#### Scenario: An older session file still loads

- **WHEN** a session file written before these fields existed is loaded
- **THEN** loading succeeds and those tabs take the ordinary defaults

#### Scenario: Restoring does not resort an already-open tab

- **WHEN** a session is restored while the configured default sort differs from a restored tab's
  saved sort
- **THEN** the restored tab keeps its saved sort

### Requirement: Session route migration is atomic and reversible
The loader SHALL validate the complete legacy snapshot before conversion, retain a pre-migration backup on first successful conversion, and write the new snapshot atomically. Missing/corrupt store boot behavior, basename selection rules and sorting defaults SHALL remain intact. Documentation SHALL explain that downgrade to a legacy binary requires restoring the backup and loses subsequent edits.

#### Scenario: Interrupted conversion
- **WHEN** a write fails during first v1-to-v2 conversion
- **THEN** the complete legacy file remains usable and no partial new store replaces it

#### Scenario: Unsupported route
- **WHEN** a route kind is unknown
- **THEN** a typed error is surfaced without opening that value through LocalProvider

### Requirement: Persisted selections are bounded without changing live selection
At most 1,000 selected basenames per tab SHALL be persisted/restored by workspace session capture. A larger live selection SHALL persist no selected names rather than an arbitrary subset; its in-session membership SHALL remain unchanged. Cursor, route, history, sort and hidden-entry settings SHALL still persist. Existing session files SHALL remain readable and restored basenames SHALL remain confined to their saved directory.

#### Scenario: Selection at the bound round-trips
- **WHEN** a tab with 1,000 selected entries is saved and restored
- **THEN** its selected basenames restore under the existing safe-directory rules

#### Scenario: Selection above the bound
- **WHEN** a tab with more than 1,000 selected entries is captured
- **THEN** no selected names are written, capture work does not enumerate the entire set, and the live selection remains intact
