# folder-suggestions Specification

## Purpose
Learns which local folders a user returns to across sessions and offers them as bounded, forgettable "Suggested" destinations, under explicit privacy guardrails and a measurement gate that decides whether the feature is on by default.

## Requirements

### Requirement: Suggestions persist in a separate bounded store
Core SHALL persist folder suggestions in a versioned TOML document named `folder-suggestions.toml` in the platform data directory, overridable as a complete file path by `QUICKTHORN_FOLDER_SUGGESTIONS_FILE` for desktop and TUI and by an explicit store path for quickthorn-cli. The document SHALL contain `version = 1`, an opaque `instance` identifier assigned when the file is created, an integer `epoch`, and zero or more folder records. Each record SHALL contain only a local folder `path` in the lossless local-path encoding used by favorites, a decayed `visits` value greater than 0 and at most 10,000, and a `last_visit` UTC calendar date. The store SHALL NOT hold timestamps finer than a day, a visit sequence, file paths, remote routes or any other activity data.

The store SHALL enforce at most 500 records, 4 MiB per file and 4,096 UTF-8 bytes per encoded path. A folder whose encoded path exceeds the path bound SHALL NOT be recorded. A missing file SHALL load as an empty store without creating a file. The suggestions file SHALL be independent of `hotlist.toml`: favorites persistence, favorites migration and backups, and any favorites import or export SHALL NOT read, write or include it.

#### Scenario: Missing file is an empty store
- **WHEN** the configured suggestions path does not exist and suggestions are loaded
- **THEN** loading succeeds with zero records and no file is created until a visit is written

#### Scenario: Records round trip through a fresh process
- **WHEN** records are written and a fresh process loads the same file
- **THEN** each path, visit value and last-visit date is returned exactly, and the file contains no other per-folder fields

#### Scenario: Favorites never carry suggestion data
- **WHEN** favorites are saved, migrated, backed up, imported or exported
- **THEN** the suggestions file is neither read nor written, and no suggestion record appears in the favorites store or in its outputs

### Requirement: Only successful visits to eligible local folders are learned
Core SHALL record a suggestion visit only from the same successful-visit events that feed session recents: one visit per successful navigation generation, including an empty folder. Failed, cancelled or stale navigation, picker highlights, pick-only resolution, enumeration batches, passive tab activation and session restore SHALL NOT count. Only folders SHALL be recorded; opening, viewing or selecting files SHALL NOT record anything.

A visit SHALL be eligible only when all of the following hold:

- its route is a local filesystem folder, not a remote, network-catalogue, server, archive-member or other virtual route;
- the cached drive snapshot places the folder on a known volume;
- that volume is not network-kind, unless `navigation.suggest_network_folders` is true;
- that volume is not classified removable, unless `navigation.suggest_removable_folders` is true;
- the folder is not in a platform temporary directory, a trash or recycle-bin directory, or Quickthorn's own data directory;
- the folder matches no user exclusion pattern.

A UNC path SHALL be treated as network-kind. Eligibility SHALL be decided from the route, the cached drive snapshot and the exclusion roots computed at workspace open. Recording a visit SHALL NOT perform directory listing, metadata, drive probing or network I/O, and SHALL NOT wait for disk writes. An ineligible visit SHALL leave the suggestions store unchanged; it can still update session recents under their own rules.

#### Scenario: Streaming navigation records one visit
- **WHEN** a successful local listing arrives in many batches
- **THEN** that folder's record gains exactly one visit, and a failed or cancelled navigation adds none

#### Scenario: Temporary and trash folders are never learned
- **WHEN** the user successfully navigates into the platform temp directory, a subfolder of it, or a trash or recycle-bin folder
- **THEN** no suggestion record is created or updated for those folders

#### Scenario: Network and removable volumes are excluded by default
- **WHEN** the user visits folders on a network-kind volume and on a removable volume with both include settings false
- **THEN** neither folder is recorded; after the corresponding include setting is set true, a later visit to that volume's folder is recorded

#### Scenario: Unknown volume is not recorded
- **WHEN** a visited local folder is not under any mount root in the cached drive snapshot, including before the snapshot is first populated
- **THEN** no record is written for it and no drive probe is started by the visit

#### Scenario: Remote and virtual routes are not learned
- **WHEN** the user visits an SFTP folder, a network catalogue, a server route or a folder inside an archive
- **THEN** the suggestions store is unchanged

### Requirement: Exclusion patterns are bounded and apply retroactively
`navigation.suggestion_exclusions` SHALL hold at most 64 patterns of at most 512 UTF-8 bytes each. A pattern SHALL be matched against an absolute local folder path written with `/` separators. A leading `~` SHALL expand to the user's home directory at workspace open. `*` SHALL match within one path segment, `?` SHALL match one character within a segment, and `**` SHALL match zero or more whole segments. A folder SHALL be excluded when a pattern matches that folder or any of its ancestors. Matching SHALL be case-insensitive on Windows and macOS and case-sensitive elsewhere. Matching SHALL run in time bounded by pattern length times path segment count, with no backtracking blow-up. Case-folding for exclusion SHALL NOT change stored path identity.

An empty, relative (other than `~`-prefixed), over-long or malformed pattern, or a list over the count bound, SHALL be refused with a typed error naming the offending entry, and nothing SHALL be written. When an accepted exclusion list is saved, every matching record SHALL disappear from live suggestions before the command reports success, and SHALL be removed from the suggestions file in the same command. If that file write fails, the command SHALL report the saved setting together with a pending-purge outcome, keep the records hidden, and retry the purge on the next store write.

#### Scenario: Adding an exclusion purges existing records
- **WHEN** records exist for `~/Clients/acme` and `~/Clients/acme/src` and the pattern `~/Clients/acme` is saved
- **THEN** both records disappear from live suggestions, and a fresh load of the suggestions file contains neither

#### Scenario: Failed purge is retried after restart
- **WHEN** an accepted exclusion list is saved but publishing its purge fails, and a fresh process attaches the store
- **THEN** saved exclusions immediately hide matching records, matching pending visits are dropped, and the next successful store write removes the matches without another settings command

#### Scenario: Globstar excludes nested folders by name
- **WHEN** the pattern `**/node_modules` is saved and the user visits `~/work/app/node_modules/pkg`
- **THEN** that folder is not recorded, because its ancestor `node_modules` matches

#### Scenario: Invalid pattern is refused atomically
- **WHEN** an update supplies a list containing an empty pattern or 65 patterns
- **THEN** it fails with a typed error naming the entry or the bound, and neither the settings file nor the suggestions file changes

#### Scenario: Case rules follow the platform
- **WHEN** the pattern `C:/Users/me/Private` is saved on Windows and the user visits `c:\users\me\private\x`
- **THEN** the visit is excluded, while the stored identity of any other record keeps its original spelling

### Requirement: Ranking uses a decayed visit count with deterministic ties
Days SHALL be UTC calendar days from an injectable wall-clock source. For a record with visit value `v` and last visit `d`, with `t` as today and `H` as a half-life of 7 days (chosen by the scripted sweep, see the gate requirement), `age = max(0, t − d)` in days and `score = v × 2^(−age / H)`. Recording a visit SHALL set `v` to `min(10000, v × 2^(−age / H) + 1)` and `d` to `t`; a new record SHALL start at `v = 1`. With this rule the score equals the sum of `2^(−(t − visit day) / H)` over past visits, so no visit log is needed. A `last_visit` later than today SHALL be treated as age 0. Records SHALL rank by score descending, then later `last_visit`, then higher `v`, then a fixed order over the exact path. That last order compares each folder name by length before its text, so `echo` comes before `alpha`.

#### Scenario: Recent regular use outranks stale heavy use
- **WHEN** folder A had 40 visits ending 120 days ago and folder B had 3 visits this week
- **THEN** B ranks above A

#### Scenario: Stale history does not inflate a revisit
- **WHEN** a folder with `v = 500` last visited 240 days ago is visited today
- **THEN** its new visit value is below 2, not 501

#### Scenario: Same-day visits add exactly
- **WHEN** a new folder is visited three times on one day
- **THEN** its visit value is 3 and its last visit is that day

#### Scenario: Clock moved backwards
- **WHEN** a record's last visit is later than the current UTC day
- **THEN** its age is treated as 0; nothing panics or reorders unpredictably, and the next visit sets its last visit to today

#### Scenario: Ties are deterministic
- **WHEN** two records have equal scores, equal last visits and equal visit values
- **THEN** they rank in the same fixed order over the exact path in every query and process

### Requirement: Decay-based pruning keeps the store bounded
Every store write and every load SHALL drop records whose score is below 0.05; with the 7-day half-life, a folder visited once expires after 31 days without visits. When recording would leave more than 500 records, the store SHALL evict the lowest-ranked record under the ranking order, including the candidate itself. A saturated store therefore keeps folders used more than a one-off visit, and does not admit a new folder whose score is lower than every retained record. Pruning SHALL be deterministic for identical inputs and days.

#### Scenario: One-off visit expires
- **WHEN** a folder visited once is not visited again for 31 days and the store is then written
- **THEN** its record is absent from the file and from live suggestions

#### Scenario: Full store evicts the weakest record
- **WHEN** 500 records exist and a new folder is visited whose score exceeds that of the lowest-ranked record
- **THEN** the lowest-ranked record is removed, the new folder is retained, and the count stays 500

#### Scenario: Saturated store drops a weaker newcomer
- **WHEN** every one of 500 records scores above 1 and a new folder is visited once
- **THEN** the new folder is not persisted, and the retained 500 are unchanged apart from their own visits

### Requirement: Writes are debounced, atomic and safe across processes
Recorded visits SHALL update live suggestions immediately and SHALL be written no later than 5 seconds after the last unwritten change, and no later than 30 seconds after the first. Workspace close and an explicit flush SHALL write immediately. Writing SHALL happen off the workspace critical lock and SHALL NOT delay navigation.

Each write SHALL take the same cooperating-process lock primitive the favorites store uses, with a bounded wait, and SHALL then:

1. re-read the effective suggestions setting and discard pending visits if it is off;
2. reload the file;
3. merge pending visits only into the store incarnation (`instance` and `epoch`) the process last loaded, or into a never-cleared newly created file when the process last observed no file;
4. otherwise discard pending visits and adopt the file;
5. prune and write a uniquely named temporary sibling, then atomically replace the target.

A lock timeout or write failure SHALL keep the prior file intact, keep at most 500 pending folder visits, and retry at the next write. Loads SHALL ignore stale temporary siblings.

#### Scenario: Crash-safe write
- **WHEN** a write is interrupted after the temporary file is created
- **THEN** the target contains either the previous or the new complete document, and the next load ignores the temporary sibling

#### Scenario: Two processes keep both visits
- **WHEN** a desktop and a TUI process sharing one file each record visits to different folders and flush
- **THEN** a fresh load contains both folders with their visits

#### Scenario: Clear in one process is not undone by another
- **WHEN** process A clears all suggestions while process B holds pending visits recorded earlier
- **THEN** B's next write discards those pending visits, and the cleared folders do not reappear

#### Scenario: Busy lock does not block browsing
- **WHEN** another process holds the store lock beyond the bounded wait
- **THEN** navigation continues, pending visits are retained up to the bound, and a later write succeeds without duplicating visits

### Requirement: Damaged or newer stores never crash or silently lose the original
A suggestions file that is unreadable, malformed TOML, over the size or count bounds, or that has an invalid field, a duplicate path, a non-finite or out-of-range visit value, or an invalid date SHALL be treated as corrupt. Under the store lock, core SHALL move the corrupt file to a single retained backup named `folder-suggestions.corrupt.toml` beside the target, replacing any older backup. It SHALL then start with an empty store and surface a typed diagnostic naming the reason and the backup path. Browsing and workspace open SHALL continue.

If the backup cannot be created, core SHALL leave the original untouched, keep suggestions inactive for that process (no recording and no writes), and surface the diagnostic. A file declaring a version newer than this build supports SHALL be left untouched, SHALL make suggestions inactive for that process, and SHALL produce a diagnostic stating that a newer Quickthorn wrote it. No suggestion store condition SHALL panic or prevent workspace open.

#### Scenario: Garbage file is backed up and replaced by an empty store
- **WHEN** the suggestions file contains invalid TOML at workspace open
- **THEN** the workspace opens, the original bytes exist in the backup file, live suggestions are empty, a diagnostic names the backup, and later visits are recorded into a new file

#### Scenario: Newer version is preserved
- **WHEN** the file declares `version = 2`
- **THEN** the file is byte-for-byte unchanged after a session with visits, no records are shown or written, and the diagnostic explains that a newer Quickthorn wrote it

#### Scenario: Backup failure keeps the original
- **WHEN** a corrupt file cannot be moved to the backup name
- **THEN** the original remains, suggestions are inactive for this process, and browsing continues with a diagnostic

#### Scenario: Initial load failure leaves browsing usable
- **WHEN** the initial suggestions load fails with a lock timeout or I/O error
- **THEN** the workspace opens and processes navigation, suggestions report `NotAttached` with no recording or writes for that process, and a typed diagnostic names the store path and reason; the next process start retries attachment

### Requirement: Forget, Clear all and turning suggestions off remove learned data
Forget SHALL remove one folder's record by exact path identity and increment `epoch`. When the folder had no record, Forget SHALL return a typed not-present outcome. Forget with the exclude option SHALL also append an exclusion pattern for exactly that folder, validated and applied like any other exclusion. Clear all SHALL remove every record, increment `epoch`, keep a valid empty file and report the number of removed records.

Suggestions SHALL be effectively enabled only when both `navigation.record_recent_folders` and `navigation.folder_suggestions` are true. Any change that makes them effectively disabled SHALL do all of the following under the store lock: delete the suggestions file, its temporary siblings and its corrupt backup; clear live suggestions; and stop recording. It SHALL report whether anything was deleted. A leftover suggestions file found while suggestions are effectively disabled SHALL be deleted at workspace open. If deletion fails, the setting SHALL stay off, live suggestions SHALL stay empty, a typed diagnostic SHALL name the path, and deletion SHALL be retried at the next workspace open. Re-enabling SHALL start from an empty store. Forget, Clear all and disabling SHALL NOT change favorites or per-tab Back/Forward history. Other running processes that share the store SHALL stop showing forgotten, cleared or disabled data within 30 seconds, by re-checking the effective setting and the store incarnation in the background, never on the query path.

#### Scenario: Forget removes one folder
- **WHEN** Forget is applied to a recorded folder
- **THEN** that folder is absent from live suggestions and from a fresh load, other records are unchanged, and a later visit starts it again at 1

#### Scenario: Forget and never suggest
- **WHEN** Forget with the exclude option is applied to `~/Private/taxes`
- **THEN** the record is removed, the exclusion list contains a pattern for exactly that folder, and later visits to it or its subfolders are not recorded

#### Scenario: Clear all keeps the feature on
- **WHEN** Clear all is applied to a store with 137 records
- **THEN** the outcome reports 137 removed, the file holds zero records with a higher epoch, and new visits are recorded

#### Scenario: Turning off deletes the file
- **WHEN** `navigation.folder_suggestions` is set false while records, a temporary sibling and a corrupt backup exist
- **THEN** all three files are gone, live suggestions are empty, and later visits create no file

#### Scenario: Turning off recent folders also stops suggestions
- **WHEN** `navigation.record_recent_folders` is set false while `navigation.folder_suggestions` stays true
- **THEN** the suggestions file is deleted and no visits are recorded until both settings are true again

#### Scenario: Another process drops cleared data
- **WHEN** the desktop clears all suggestions while a TUI process sharing the file is idle with Suggested entries loaded
- **THEN** within 30 seconds the TUI's picker shows no Suggested entries, without any read on its query path

#### Scenario: Deletion failure is truthful
- **WHEN** the suggestions file cannot be deleted while turning suggestions off
- **THEN** the setting is saved off, nothing is shown or recorded, and a diagnostic names the file that still exists

### Requirement: The default depends on a recorded measurement gate
The compiled default of `navigation.folder_suggestions` SHALL be true only when the checked-in gate result records a pass. Otherwise it SHALL be false, while the feature remains available by explicitly enabling it. A regression test SHALL fail when the compiled default and the recorded verdict disagree.

The gate SHALL run a deterministic evaluator that uses the production eligibility, ranking, section and search matching code. It SHALL compare the candidate, decayed ranking against a plain-recency baseline. The baseline SHALL have identical eligible data, sections and slot counts, but order Suggested entries and non-favorite search ties by most recent visit.

The unit of measurement is a task: a jump navigation (not a parent, child or history step) to a previously visited folder that is neither a favorite nor the current folder. The primary metric SHALL be mean keystrokes per task: the fewer of (a) arrow presses plus Enter from the empty query and (b) the shortest typed prefix of the folder name that brings it within reach, plus the arrow presses and Enter. When neither reaches the folder, the cost SHALL be the length of the full typed path plus Enter. Hit rate in the first five Suggested rows and mean reciprocal rank SHALL be reported but SHALL NOT gate.

The gate SHALL pass only when both of the following hold:

- On the committed seeded scenario corpus, the candidate's mean cost is at most 0.90 times the baseline's, and no scenario family's mean cost exceeds 1.05 times its baseline.
- On at least one opt-in real-use trace spanning at least 14 distinct days and 300 tasks, the candidate's mean cost is at most 0.95 times the baseline's, and the upper bound of the 95% paired bootstrap interval (2,000 resamples, recorded seed) of the per-task cost difference is below zero.

The half-life SHALL be chosen from {7, 14, 30} days using the scripted corpus alone, before the real trace is evaluated (the recorded sweep chose 7 days). The chosen value, corpus seed, evaluator version and aggregate metrics SHALL be recorded with the verdict.

#### Scenario: Unpassed gate keeps the feature opt-in
- **WHEN** the recorded gate result is missing or failing
- **THEN** a fresh settings file reports `navigation.folder_suggestions = false`, no suggestions file is created by browsing, and explicitly enabling the setting starts recording

#### Scenario: Default and verdict cannot drift
- **WHEN** the compiled default is changed without a matching passing gate result, or vice versa
- **THEN** the regression test fails

#### Scenario: Evaluation is reproducible
- **WHEN** the evaluator runs twice on the committed corpus with the same seed and parameters
- **THEN** it reports identical per-family and aggregate metrics and the same verdict

#### Scenario: Evaluator exercises production ranking
- **WHEN** production ranking or matching changes the order of an evaluated result
- **THEN** the evaluator's reported costs change accordingly, without a separate copy of those rules

### Requirement: The measurement trace is opt-in, local and bounded
A real-use trace SHALL be recorded only while `QUICKTHORN_SUGGESTIONS_TRACE` names a file path at process start; no trace SHALL be written otherwise. The trace SHALL contain one line per eligible successful visit: format version, sequence number, UTC day, a per-process session number, navigation origin (`jump`, `adjacent` or `history`), whether the folder was a favorite at that moment, and the folder path. It SHALL contain nothing for ineligible visits. It SHALL stop at 200,000 lines or 64 MiB, whichever comes first, with a final marker line.

The product SHALL never read the trace. Only the evaluator SHALL read it, and the evaluator's output SHALL contain aggregate metrics only, never paths. Documentation SHALL state that the trace contains folder paths and must not be committed or shared.

#### Scenario: Trace off by default
- **WHEN** Quickthorn runs without `QUICKTHORN_SUGGESTIONS_TRACE`
- **THEN** no trace file exists after navigation

#### Scenario: Trace records eligible visits with their origin
- **WHEN** the variable is set and the user opens a favorite, enters a child folder and visits a temp folder
- **THEN** the trace has a `jump` line flagged as a favorite and an `adjacent` line, and no line for the temp folder

#### Scenario: Evaluator output has no paths
- **WHEN** the evaluator runs on a trace
- **THEN** its human and JSON output contain counts and metrics but no folder path or name from the trace

### Requirement: Suggestions are drivable headless
`quickthorn-cli` SHALL expose `suggestions list`, `suggestions forget <PATH> [--exclude]`, `suggestions clear` and `suggestions evaluate`, operating through the same core store and typed outcomes as the frontends, against an explicit store path or the default. `list` SHALL print one JSON record per suggestion in rank order with path, visit value, last visit and score for today, plus one status record: effective enabled state, record count, epoch and any diagnostic. It SHALL accept bounded `--offset` and `--len`.

`quickthorn-cli settings set` SHALL change every suggestion setting, including the exclusion list given as a JSON array of strings. It SHALL apply the same deletion and purge side effects as other frontends, to the suggestions file named by `--suggestions-store PATH` or the default path. `quickthorn-cli workspace` SHALL accept `--suggestions-store PATH`. Dev-fixture builds SHALL also accept `--today YYYY-MM-DD` so product loops can control days. Failures SHALL exit non-zero with the typed reason.

#### Scenario: Visits become ranked records
- **WHEN** a workspace with a temporary store visits A, B, A, A, flushes and exits, and `suggestions list` runs against that store
- **THEN** A is listed before B with visit values 3 and 1

#### Scenario: CLI forget and clear change the file
- **WHEN** `suggestions forget` removes A and `suggestions clear` then runs
- **THEN** after each command, a fresh `list` and the file on disk reflect the removal

#### Scenario: CLI disable deletes the store
- **WHEN** `settings set navigation.folder_suggestions false` runs with a populated suggestions file
- **THEN** the file no longer exists, and `suggestions list` reports suggestions disabled with zero records

#### Scenario: Evaluate prints the verdict
- **WHEN** `suggestions evaluate` runs on the committed corpus
- **THEN** it prints per-family and aggregate costs for both policies and a pass or fail verdict, and exits zero whether the verdict is pass or fail
