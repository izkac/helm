# multi-rename Specification

## Purpose
TBD - created by archiving change phase-6-multi-rename. Update Purpose after archive.

## Requirements

### Requirement: Multi-rename preview is computed in core without writes
Quickthorn SHALL compute a live multi-rename preview in core from an ordered list of
source basenames and `MultiRenameRules` (a rename mask, search/replace that is
literal or a regular expression, `[C]` counter with start/step/width, and case
transform none|upper|lower|title). Preview MUST NOT perform VFS writes. Each
row SHALL report the proposed destination basename and a status of Ok,
Unchanged, Collision, or Invalid.

Per name, the mask applies first: `[N]` is the name without its last
extension, `[E]` the extension without the dot (a leading dot belongs to the
name), `[C]` the counter, and other text is literal; an empty `[E]` drops the
`.` written right before it, and an empty mask keeps the name. Search/replace
then runs on the result; with `regex` set, search is a regular expression and
replace may use `$1` / `${name}`. `[C]` in the replacement expands next, and
the case transform runs last. `mask` and `regex` default to empty / false, so
older callers keep literal search on the unchanged name. An uncompilable
regular expression is refused by the argument check with its reason.

#### Scenario: Mask builds names from name, extension and counter
- **WHEN** preview runs on `photo.jpg` and `notes` with mask `[N]_[C].[E]`
  (counter start 1, width 2)
- **THEN** the destinations are `photo_01.jpg` and `notes_02`

#### Scenario: Regex search uses capture groups
- **WHEN** preview runs on `report-2024.pdf` with regex search `^(\w+)-(\d+)`
  and replace `$2-$1`
- **THEN** the destination is `2024-report.pdf`

#### Scenario: Invalid regex is refused with its reason
- **WHEN** preview or apply is dispatched with `regex: true` and search `(`
- **THEN** the command fails argument validation naming an invalid regular
  expression and nothing is renamed

#### Scenario: Search replace and counter produce new names
- **WHEN** preview runs on basenames `a.txt`, `b.txt` with replace template
  containing `[C]` (start 1, step 1, width 2) and a search/replace that yields
  distinct names
- **THEN** the preview rows list the expanded destinations in selection order
  and no filesystem mutation occurs

#### Scenario: Duplicate destinations are Collision
- **WHEN** rules would map two sources to the same destination basename
- **THEN** those rows are marked Collision

#### Scenario: Existing non-participant destination is Collision
- **WHEN** a proposed destination already exists under the parent directory and
  is not one of the sources being renamed
- **THEN** that row is marked Collision

### Requirement: Apply is one MultiRename engine job
Applying a multi-rename SHALL submit a single `JobRequest::MultiRename` with
ordered `(from, to)` VPaths derived from the active selection (or chosen
paths) and validated preview. Apply MUST refuse when any row is Collision or
Invalid. No-op (Unchanged) pairs MAY be omitted from the job. The engine SHALL
execute renames via `VfsProvider::rename` (MoveEntry plan items), using
temporary intermediate names within the same job when a destination is still
occupied by a participant source.

#### Scenario: Selection renames as one job
- **WHEN** `file.multi_rename.apply` runs on a valid non-colliding preview for
  two selected files
- **THEN** exactly one MultiRename job is submitted and both files exist under
  their new names after clean completion

#### Scenario: Apply refuses collisions
- **WHEN** preview contains a Collision or Invalid row
- **THEN** apply fails with a typed error and no MultiRename job is submitted

### Requirement: Undo is one reverse MultiRename job
After a MultiRename job completes with reversible effects, the operation engine SHALL
place its inverse pairs in the workspace-global undo slot rather
than a private multi-rename slot. `file.undo` SHALL submit one reverse job with
those pairs. `file.multi_rename.undo` SHALL remain a compatibility alias that
works only while that multi-rename still owns the global slot. Missing,
replaced, busy, or spent undo MUST fail with a typed error and MUST NOT submit
a job.

#### Scenario: Undo restores original names
- **WHEN** a successful multi-rename owns the global slot and `file.undo` completes cleanly
- **THEN** the previously renamed entries exist under their original basenames

#### Scenario: Undo without prior apply fails closed
- **WHEN** global or compatibility undo is dispatched with no applicable ready slot
- **THEN** the command fails with a typed error and no job is submitted

#### Scenario: Newer action replaces multi-rename undo
- **WHEN** another mutating job completes after multi-rename and owns the global slot
- **THEN** the prior multi-rename cannot be reversed through its compatibility alias

### Requirement: Multi-rename works on selection via VFS rename
Multi-rename SHALL operate on the workspace selection (`chosen_paths`), same
as other batch file ops, and MUST go through the operation engine / VFS rename
path so local, archive, and remote providers that support rename share one
implementation. An empty selection MUST be refused rather than renaming the
whole directory.

#### Scenario: Empty selection refused
- **WHEN** apply is dispatched with nothing chosen
- **THEN** the command fails with a typed error and no job is submitted

### Requirement: Named multi-rename presets persist in a versioned core store
Quickthorn SHALL persist named `MultiRenameRules` presets in a versioned `multi_rename_presets.toml` store managed by `quickthorn-core`, exposing `file.multi_rename.preset_save`, `file.multi_rename.preset_load`, `file.multi_rename.preset_delete`, and `Query::MultiRenamePresets`. Malformed preset files SHALL fail loudly with typed errors rather than silently overwriting user data.

#### Scenario: Saved preset reloads identical rename rules
- **WHEN** a user saves a preset named `"photo-dates"` with mask `[YMD]_[N]_[C].[E]` and later loads `"photo-dates"`
- **THEN** the loaded rules match the saved mask, regex flag, counter settings, and case transform exactly

### Requirement: Mask expands substring slices, parent folder, timestamps, and lazy EXIF tokens
`MultiRenameRules` mask expansion SHALL support:
- 1-based Unicode character slices on name/extension/parent (e.g., `[N1-5]`, `[N3-]`, `[N-4]`, `[P]`),
- entry modification timestamp tokens (`[Y]`, `[M]`, `[D]`, `[h]`, `[m]`, `[s]`, `[YMD]`, `[hms]`), and
- bounded lazy EXIF/image tokens (`[exif.date]`, `[exif.ymd]`, `[exif.width]`, `[exif.height]`, `[exif.camera]`) read from file headers ONLY when referenced in the mask.
Files lacking EXIF metadata or containing corrupt EXIF headers MUST NOT panic and SHALL expand missing EXIF tokens to empty string while flagging an informational note on the preview row.

#### Scenario: Timestamp and substring tokens format proposed names
- **WHEN** preview runs on `vacation_photo.jpg` (mtime `2026-07-14 09:05:03` in parent `trip`) with mask `[YMD]_[P]_[N1-8].[E]`
- **THEN** the proposed basename is `20260714_trip_vacation.jpg`

#### Scenario: EXIF tokens do not read files unless referenced
- **WHEN** preview runs with mask `[N]_[C].[E]` (no `[exif.*]` tokens)
- **THEN** zero file content reads are performed against the VFS

#### Scenario: Corrupt EXIF header never panics
- **WHEN** preview runs with mask `[exif.ymd]_[N].[E]` over a truncated JPEG fixture
- **THEN** preview completes without panic and falls back cleanly for the missing EXIF date

### Requirement: Multi-rename supports editing proposed names in the external editor
Quickthorn SHALL expose `file.multi_rename.edit_names_begin` (exporting the current ordered proposed basenames to a private temp file and launching the configured F4 editor) and `file.multi_rename.edit_names_import` (loading edited lines back as explicit per-row overrides into the live preview). Import MUST reject mismatched line counts with a typed error, and every imported name MUST pass the same filename validation, collision detection, single-job `MultiRename` apply, and global undo guarantees as rule-generated names.

#### Scenario: Edited names import into preview and apply cleanly
- **WHEN** a 2-file preview is exported, edited to `alpha.txt` and `beta.txt`, imported, and applied
- **THEN** preview marks both rows `Ok` and `file.multi_rename.apply` renames both files as one undoable job

#### Scenario: Line-count mismatch is refused on import
- **WHEN** a 3-file exported list is edited down to 2 lines and imported
- **THEN** import fails with a typed line-count mismatch error and existing preview targets remain unchanged
