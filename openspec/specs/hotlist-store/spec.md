# hotlist-store Specification

## Purpose
Persist ordered directory favorites with stable identity, typed targets, recoverable migration and serialized revision-checked metadata transactions.

## Requirements

### Requirement: Hotlist entries use a versioned typed TOML store
The core SHALL own an injectable `HotlistStore` whose default path is `data_dir()/hotlist.toml`. The v2 document SHALL preserve ordered favorite records with stable IDs, labels, typed targets, optional group IDs, aliases and quick-key slots, ordered one-level groups, and a store revision. Labels SHALL be allowed to repeat; IDs, assigned aliases and assigned slots MUST be unique in their respective domains. A missing file SHALL load empty without creating a file. A missing version SHALL mean legacy v1. V1 validation SHALL continue to reject duplicate names; v2 SHALL reject duplicate IDs, invalid references/targets, malformed TOML, unknown fields and unsupported versions through typed errors, never an empty replacement list.

The store SHALL enforce limits of 10,000 favorites, 256 groups, 256 UTF-8 bytes per label/group name, 64 bytes per alias, 64 KiB per encoded target and 16 MiB per file. Exceeding limits SHALL preserve the original file and return a typed limit error. Paths SHALL retain lossless core identity independently of display text.

#### Scenario: Missing file is a fresh hotlist
- **WHEN** the configured hotlist path does not exist
- **THEN** loading succeeds with zero entries and does not create the file

#### Scenario: Ordered entries round trip
- **WHEN** favorites with stable IDs and duplicate labels are saved and loaded through a fresh store handle
- **THEN** their IDs, labels, typed targets, order, groups, aliases and quick keys are preserved exactly

#### Scenario: Invalid documents fail loud
- **WHEN** a document has an unsupported version, malformed or unknown field, invalid reference/target, duplicate ID/alias/slot, or a duplicate name in v1
- **THEN** loading returns the corresponding typed error and does not substitute an empty list

#### Scenario: Excess input is not truncated
- **WHEN** a load or mutation exceeds a documented bound
- **THEN** the store reports the limit and preserves all previously valid durable and live data

### Requirement: Hotlist updates are immediate and atomic
Mutations SHALL serialize the complete reload/validate/mutate/publish transaction across cooperating processes, use unique temporary siblings and atomic replacement, and publish live state only after durable success. Explicit edits/removal/reorder/Undo SHALL carry an expected store revision and reject stale revisions. Lock waits SHALL be bounded and SHALL NOT hold the workspace critical lock. A failed write SHALL leave the prior target intact; loads SHALL ignore stale temporary siblings.

Add SHALL append a new stable record for a new typed target even if its label already exists. Adding an already-saved target SHALL return its first existing record in saved order without overwriting or duplicating it. ID-addressed edit SHALL retain that record's position unless a separate reorder is requested. Remove SHALL affect only shortcut metadata. A last-mutation Undo token SHALL be bounded and revision-checked, never overwrite intervening edits, and never mutate files at a favorite target.

#### Scenario: ID-addressed editing retains order
- **WHEN** an existing favorite is edited by its stable ID without a reorder request
- **THEN** its metadata changes in place and its saved list position remains unchanged

#### Scenario: Same name saves distinct folders
- **WHEN** folders `/client-a/src` and `/client-b/src` are added with label `src`
- **THEN** both survive in order with distinct IDs and neither path replaces the other

#### Scenario: Repeated add reveals an existing favorite
- **WHEN** an already-saved typed target is added again
- **THEN** the first matching saved record is returned without changing its label, order or target

#### Scenario: Failed save preserves old data
- **WHEN** a mutation cannot write or replace the document
- **THEN** it returns a typed I/O error and a fresh load still returns the prior complete entries

#### Scenario: Stale temporary file is not data
- **WHEN** stale temporary siblings exist beside a valid or missing target
- **THEN** load reads only the target and transactions use their own temporary files safely

#### Scenario: Concurrent saves do not lose entries
- **WHEN** two cooperating workspace processes add distinct targets concurrently
- **THEN** successful transactions retain both additions and a process with a stale edit revision receives a conflict instead of overwriting them

#### Scenario: Undo refuses intervening changes
- **WHEN** a favorite is removed and the store changes before its Undo is requested
- **THEN** Undo reports a revision conflict and preserves the newer store

### Requirement: The store ships a reviewable example
The core crate SHALL include a checked example document matching the current schema and the loader SHALL remain dependency-free beyond the repository's existing serde, TOML, and platform path stack.

#### Scenario: Example parses as current schema
- **WHEN** the checked hotlist example is loaded by the production parser
- **THEN** it succeeds and contains the documented ordered entries

### Requirement: Legacy favorites migrate recoverably
Loading an accepted v1 store SHALL migrate once under the transaction lock, retain a recoverable exclusive pre-migration backup before publication, and preserve every name, path and order while assigning durable stable IDs. A versionless document SHALL use v1 rules. Same-target legacy aliases SHALL remain preserved. Remote or virtual legacy targets without an unambiguous durable identity SHALL remain unresolved repairable entries. Failure to create a backup or publish v2 SHALL preserve v1 and return an actionable typed error. The documented rollback SHALL require explicit backup restoration and explain that post-migration changes would be lost.

#### Scenario: Versionless store survives fresh-process migration
- **WHEN** a versionless valid v1 file is loaded and the application is restarted after migration
- **THEN** all entries retain original names/paths/order, assigned IDs remain stable and the original backup is available

#### Scenario: Ambiguous remote migration never guesses
- **WHEN** a legacy target cannot be mapped unambiguously to a saved connection and relative path
- **THEN** migration retains its original target as needing repair without selecting a similar host or dropping the entry

#### Scenario: Backup failure prevents partial migration
- **WHEN** the pre-migration backup cannot be created
- **THEN** the original v1 file remains intact, no v2 success is reported and browsing remains available with a diagnostic

### Requirement: Favorite organization changes metadata only
The store SHALL support label/target/alias/quick-key editing, record reordering, one-level group creation/rename/reorder/removal and moving records between groups. Removing a group SHALL move its entries to Ungrouped without deleting them. Alias comparisons SHALL follow the documented Unicode lowercase rule; quick-key slots SHALL be unique integers from 1 to 9. Invalid fields or conflicts SHALL leave the durable and live collection unchanged.

#### Scenario: Group removal retains its folders
- **WHEN** a group with saved favorites is removed
- **THEN** its favorites move to Ungrouped with identities and targets preserved and no filesystem mutation occurs

#### Scenario: Alias conflict is not a rename
- **WHEN** an edit assigns an alias or quick-key slot already owned by another record
- **THEN** it fails with a typed field conflict and neither favorite changes

### Requirement: External changes refresh cached favorites safely
The core SHALL invalidate and refresh cached favorite observations when external store changes are detected without loading the file for every search. Refresh errors SHALL preserve last valid observations and actionable diagnostics; mutation SHALL remain unavailable until a valid revision is loaded. Pending editor drafts SHALL retain their original expected revision.

#### Scenario: Another process edits an open favorite
- **WHEN** another process saves a new store revision while an editor has an older draft
- **THEN** observations expose the new revision, the draft remains available, and saving it reports a conflict instead of silently overwriting the external edit

### Requirement: Favorites can store fixed left and right pairs
The store SHALL support a pair record kind alongside the single-folder favorite. A pair SHALL hold exactly one left target and exactly one right target. Each target SHALL use a target form a single-folder favorite accepts. A pair SHALL follow the same rules as other records for stable ID, label, optional group, alias, quick-key slot and saved order. Pairs SHALL count toward the 10,000-record limit, and each side SHALL be subject to the 64 KiB encoded-target limit. Both sides SHALL be validated before a mutation is published. An invalid side SHALL reject the whole mutation with a typed error that names the side. The same target MAY appear on both sides. Adding a pair whose left and right targets both equal those of an existing pair SHALL return the first such pair in saved order without changing it. A pair and a single-folder favorite that share a target SHALL remain independent records. A new pair SHALL NOT contain an unresolved legacy target.

#### Scenario: Pair round trips through a fresh store
- **WHEN** a pair with a local left target and a saved-connection right target is added, and the store is reloaded through a fresh handle
- **THEN** its ID, label, group, alias, quick key, order and both typed targets are preserved exactly, each on its own side

#### Scenario: Adding the same pair reveals the existing record
- **WHEN** a pair is added whose left and right targets both equal those of an existing pair
- **THEN** the existing pair is returned, and no record, label or order changes

#### Scenario: An invalid side rejects the whole pair
- **WHEN** a pair mutation has a valid left target and a right target that exceeds the target limit or names no valid form
- **THEN** a typed error names the right side, and the durable and live collections stay unchanged

### Requirement: Targets can carry an optional arrival view preset
A single-folder target and each side of a pair SHALL be able to carry an optional view preset. Each preset field SHALL be optional:
- sort key (`name`, `ext`, `size` or `mtime`) together with a direction (`asc` or `desc`)
- a name-filter pattern of 1 to 256 UTF-8 bytes with no control characters, using the listing quick-filter matching rules
- hidden-entry visibility, `show` or `hide`
- a cursor landing of `newest-file`

An absent field SHALL mean the preset leaves that view aspect unchanged. A preset with no fields SHALL be stored as no preset. A preset SHALL NOT contain commands, scripts or any path other than its target. An invalid value, or a sort key without a direction, SHALL fail with a typed field error and leave the collection unchanged.

#### Scenario: Partial preset round trips
- **WHEN** a favorite is saved with only a sort of `mtime` `desc` and a `newest-file` landing, and is then reloaded
- **THEN** exactly those two preset fields are present, and the filter and hidden-entry fields remain absent

#### Scenario: Invalid preset filter is refused
- **WHEN** an edit sets a preset filter longer than 256 UTF-8 bytes or containing a newline
- **THEN** the edit fails with a typed field error, and the favorite and store revision are unchanged

### Requirement: The store writes the lowest schema version its contents need
The store SHALL read v1 (through the existing legacy migration), v2 and v3 documents. It SHALL publish v2 while no record is a pair and no target carries a preset. It SHALL publish v3 when at least one such record exists.

The first v3 publish over a v2 document SHALL create an exclusive, recoverable backup of the v2 document, and it SHALL do so before publishing. An existing backup SHALL NOT be overwritten.

A transaction that removes the last pair and the last preset SHALL publish v2. A v3 document SHALL declare `version = 3`, so builds that support only v2 report an unsupported version instead of misreading fields.

Unknown fields, versions above 3, and pair or preset fields inside a document that declares v2 SHALL fail with typed errors, never an empty replacement collection. Backup failure SHALL prevent the v3 publish and leave the v2 document intact.

#### Scenario: Collections without places stay v2
- **WHEN** a v2 store is edited by adding, reordering and grouping single-folder favorites without presets
- **THEN** the published document still declares v2, and no backup is created

#### Scenario: First pair upgrades with a backup
- **WHEN** the first pair is added to a v2 store
- **THEN** a recoverable copy of the prior v2 document exists before the v3 document is published, and a fresh load returns every earlier record unchanged plus the pair

#### Scenario: Removing the last place feature returns to v2
- **WHEN** the only pair is removed and the only preset is cleared in later transactions
- **THEN** the next published document declares v2 and can be loaded by v2 rules

#### Scenario: Backup failure blocks the upgrade
- **WHEN** the v2 backup cannot be created while adding the first preset
- **THEN** the mutation fails with an actionable typed error, the v2 document is unchanged, and no v3 success is reported

### Requirement: The checked example documents places and downgrade
The checked `hotlist.toml.example` SHALL include a valid v2 example and a valid v3 example. The v3 example SHALL contain a pair with a preset on each side and a single-folder favorite with a partial preset. Both examples SHALL load through the store's own validation. The accompanying documentation SHALL describe the field bounds, the rule that a file is written as v3 only when needed, the v2 backup, and how to downgrade. To downgrade, the user either removes pairs and presets so the next write is v2, or explicitly restores the backup and loses later edits.

#### Scenario: Example documents load
- **WHEN** the checked v2 and v3 examples are loaded by the store's tests
- **THEN** both load successfully with the documented records, targets and presets

### Requirement: Aliases are addressable path tokens
A new or edited alias SHALL be 1 to 64 UTF-8 bytes long. It SHALL NOT contain `/`, `\`, Unicode whitespace or control characters. It SHALL NOT begin with `@`, and it SHALL NOT be `.` or `..`. A violation SHALL produce a typed alias field error and leave the durable and live collection unchanged. Alias uniqueness and alias-path resolution SHALL use the same Unicode lowercase comparison key, so no two favorites can claim one alias path. An alias saved before this rule that violates it SHALL still load, SHALL stay unique and searchable, and SHALL be reported in observations as not usable with `@` until it is edited. Loading SHALL NOT fail on it, rewrite it or drop it.

#### Scenario: Separator in a new alias is refused
- **WHEN** an edit assigns the alias `logs/app`
- **THEN** it fails with a typed alias field error naming the forbidden character, and the store revision does not change

#### Scenario: Legacy alias with a space loads and is flagged
- **WHEN** a store whose favorite has the alias `my logs` from an earlier build is loaded
- **THEN** the load succeeds, the favorite is found by searching `my logs`, and its observation marks the alias as not usable with `@`

#### Scenario: Case variants are one alias
- **WHEN** a favorite has the alias `logs` and another edit assigns `LOGS`
- **THEN** the edit fails with a typed alias conflict, and `@LOGS/x` resolves below the favorite whose alias is `logs`

### Requirement: Dynamic targets are stored as validated template variants
The favorites store SHALL add two target variants: a local template, and a remote template holding a saved-connection ID plus a provider-relative template. Both SHALL store only the canonical template text defined by `dynamic-folder-targets`. Loading and every mutation SHALL validate the grammar, token placement, local-only token rules and bounds: at most 4,096 UTF-8 bytes and 32 tokens per template, 128 bytes per environment name, and 255 bytes per newest-child pattern, all within the store's existing 64 KiB per-target bound. An invalid dynamic target in a loaded document SHALL fail the load with a typed error naming the record ID and byte offset, and SHALL NOT fall back to an empty or partial collection. A rejected mutation SHALL leave the durable and live collections unchanged. A dynamic target's identity SHALL be its variant, connection reference and canonical template, so it never matches a literal folder target when an already-saved target is detected. The store SHALL never persist resolved paths, preview results or environment values.

#### Scenario: Dynamic record round trips exactly
- **WHEN** a local template `{documents}/Reports/{yyyy}` and a remote template `/var/log/{yyyy-mm-dd}` are saved and loaded through a fresh store handle
- **THEN** both records keep their IDs, labels, variants, connection reference and canonical template text byte for byte

#### Scenario: Hand-edited invalid token fails loudly
- **WHEN** a store file is edited to contain a template with `{month}`
- **THEN** loading returns a typed invalid-template error naming that record and offset, prior live favorites are preserved, and mutation stays unavailable until the file is repaired

#### Scenario: Resolved values are never written
- **WHEN** a dynamic favorite is resolved, previewed and opened several times
- **THEN** the store file and its revision are unchanged

#### Scenario: Current folder saved while a template resolves there
- **WHEN** Add current saves `/home/me/Documents/Reports/2026` while a template favorite currently resolves to the same folder
- **THEN** a new literal favorite is created and the template favorite is unchanged

### Requirement: Dynamic targets use a gated schema version
Documents containing at least one dynamic target SHALL declare the dynamic-target schema version. This is the next schema version after the one in effect when this change lands, and it includes every earlier version's content. A transaction SHALL publish the dynamic-target version only while the collection contains a dynamic target. Removing the last dynamic target SHALL publish the lowest version the remaining content needs. The first publish that raises the version for a dynamic target SHALL first create a recoverable exclusive backup of the prior document. A backup failure SHALL abort the publish and leave the prior document intact. Builds that do not support the dynamic-target version SHALL report a typed unsupported-version error naming the found and supported versions. A document that declares an earlier version but contains a dynamic target variant SHALL fail with a typed error.

#### Scenario: Store without dynamic targets keeps its version
- **WHEN** a collection with only literal and remote-folder favorites is saved
- **THEN** the document keeps the version it needed before this change

#### Scenario: First dynamic save keeps a backup
- **WHEN** the first dynamic favorite is saved into an existing store
- **THEN** the prior document is preserved as a recoverable backup before the file declares the dynamic-target version

#### Scenario: Older build rejects clearly
- **WHEN** a build without dynamic-target support opens a document that declares the dynamic-target version
- **THEN** it reports the unsupported version by number, does not substitute an empty collection, and does not rewrite the file

#### Scenario: Removing the last dynamic favorite lowers the version
- **WHEN** the only dynamic favorite is removed
- **THEN** the next published document declares the lowest version its remaining content needs

### Requirement: The store example documents dynamic targets
The checked store example SHALL include local date, known-folder, environment, newest-child and repository-root templates plus a remote date template. It SHALL document the token table, the escape rules, native-form conversion, the bounds and the version rule, and it SHALL load through the production parser.

#### Scenario: Dynamic example parses
- **WHEN** the checked example is loaded by the production parser
- **THEN** it succeeds and yields each documented dynamic record with its canonical template

### Requirement: Favorite state lives in a machine-local sidecar
The core SHALL keep recorded favorite identity and health in a versioned TOML sidecar beside the resolved favorites store, named after the store's file stem with a `-state.toml` suffix (default `data_dir()/hotlist-state.toml`; a `QUICKTHORN_HOTLIST_FILE` of `/x/fav.toml` uses `/x/fav-state.toml`). Records SHALL be keyed by stable favorite ID. Each record SHALL hold an optional identity bound to a digest of the favorite target it was captured for, an optional typed identity-unsupported reason, and optional health: last success day, last failure day, last failure cause, and which outcome was latest. A missing sidecar SHALL load as empty state without creating a file. Writing the sidecar SHALL NOT modify the favorites store file or change its revision. Favorite export, import, and any sharing of favorites SHALL exclude the sidecar. The core crate SHALL ship a checked example and a schema description for the sidecar.

#### Scenario: Recording state leaves the favorites store untouched
- **WHEN** an outcome or identity is recorded while a manager draft holds the current store revision
- **THEN** the favorites store bytes and revision are unchanged and saving that draft raises no conflict

#### Scenario: Custom store path keeps its own sidecar
- **WHEN** `QUICKTHORN_HOTLIST_FILE` names a different favorites file
- **THEN** state is read from and written to the sidecar beside that file, not to the default data-directory sidecar

#### Scenario: Missing sidecar is fresh state
- **WHEN** no sidecar exists
- **THEN** every favorite loads with no recorded health or identity, all favorites remain usable, and no file is created until state is recorded

### Requirement: Favorite state is bounded and merges monotonically
The sidecar SHALL hold at most 10,000 records and at most 4 MiB. Failure causes SHALL come from a closed documented set. Days SHALL be local calendar dates. Writers SHALL serialize reload/merge/write under a sidecar lock separate from the favorites store lock, with a bounded wait of 2 seconds, a unique temporary sibling and atomic replacement. A merge SHALL keep the later day for each health field and the most recent identity capture, so concurrent writers never replace newer recorded state with older state. A write SHALL prune records whose favorite IDs are absent from the currently loaded, valid favorites revision. When the favorites store failed to load, no record SHALL be pruned. Exceeding a bound SHALL drop the new update with a diagnostic; it SHALL NOT truncate existing records.

#### Scenario: Concurrent recorders keep both outcomes
- **WHEN** two workspace processes record outcomes for different favorites at the same time
- **THEN** a fresh load contains both records

#### Scenario: Removed favorite's state is pruned
- **WHEN** a favorite is removed and a later state write occurs against the valid store revision without it
- **THEN** that favorite's record is absent from the sidecar

#### Scenario: Store failure prevents pruning
- **WHEN** the favorites store cannot be loaded and state is written
- **THEN** no existing sidecar record is removed

### Requirement: Favorite state failures never block favorites
A malformed or oversized sidecar SHALL be preserved under a documented `.corrupt` sibling name, replacing any older preserved copy. Loading SHALL then continue with empty state and a diagnostic. A sidecar declaring a newer unsupported version SHALL be left untouched, and state recording SHALL be disabled for that session with a diagnostic. A lock timeout or write failure SHALL drop only the pending state update. None of these SHALL change favorites, navigation outcomes or favorites-store mutations.

#### Scenario: Corrupt sidecar is set aside
- **WHEN** the sidecar contains invalid TOML
- **THEN** it is preserved as the `.corrupt` copy, favorites load and open normally, and health starts empty with a diagnostic

#### Scenario: Newer sidecar is not downgraded
- **WHEN** an older build loads a sidecar written with a newer version
- **THEN** the file is not rewritten or renamed and that build records no state

### Requirement: Recorded identity applies only to the target it was captured for
An identity SHALL be used only while its target digest equals the digest of the favorite's current target. After the target is edited in the manager, changed by an external edit, or updated by relocation, an old identity SHALL be ignored for resolution and replaced by the next capture. Remote, unresolved-legacy and other non-local targets SHALL never carry an identity.

#### Scenario: Edited target cannot relocate to the old folder
- **WHEN** a favorite's path is edited to another folder that later goes missing
- **THEN** opening it does not offer the previously identified folder as a relocation

#### Scenario: Remote favorite has no identity
- **WHEN** a saved-connection favorite is opened successfully
- **THEN** its state may record health but never an identity

### Requirement: Favorites import applies as one append-only transaction
Applying an import preview SHALL run as one transaction of the favorites store's cross-process read/validate/mutate/publish cycle. The transaction SHALL carry the store revision the preview was computed against. It SHALL fail with a typed revision conflict, writing nothing, if the stored revision differs. It SHALL append only the selected new favorites after existing favorites in source order, and only the groups they need after existing groups. It SHALL NOT edit, reorder, regroup or remove an existing favorite or group. It SHALL NOT assign an alias or quick-key slot that another record holds when the lock is acquired. The complete resulting document SHALL be validated against the store's limits before publication. Any failure SHALL leave the durable and live collections unchanged, with no partial import. Success SHALL publish one new revision and record one bounded Undo entry. That Undo entry, checked against the resulting revision, SHALL remove exactly the favorites and groups the import created and SHALL report a conflict instead of reverting intervening edits.

#### Scenario: Stale preview cannot apply
- **WHEN** another process adds a favorite after a preview was computed and the preview is then applied
- **THEN** apply returns a revision conflict, the store keeps the other process's favorite, and no imported favorite is written

#### Scenario: Import is all or nothing
- **WHEN** writing the store fails partway through applying 300 selected candidates
- **THEN** a fresh load returns the exact pre-import collection and the result is a typed I/O error

#### Scenario: One Undo removes the whole import
- **WHEN** an import creates 40 favorites and 3 groups and Undo is requested before any other change
- **THEN** exactly those 40 favorites and 3 groups are removed, and every earlier favorite keeps its ID, order and group

#### Scenario: Undo after an edit refuses
- **WHEN** a user renames an imported favorite after the import and then requests the import's Undo
- **THEN** Undo reports a revision conflict and the store keeps both the import and the rename

### Requirement: Folded favorite groups are remembered on this machine
Core SHALL keep the IDs of folded favorite groups in a versioned TOML file beside the resolved favorites file, named after its stem with a `-view.toml` suffix (default `data_dir()/hotlist-view.toml`). It SHALL hold at most 256 group IDs. Groups SHALL be unfolded unless recorded there, and core SHALL NOT fold or unfold a group on its own. Folding SHALL NOT change the favorites file, its revision, its version or the favorite-state sidecar, and SHALL be excluded from favorites export and import. Writes SHALL reload, merge the requested change, drop IDs of groups absent from the currently loaded valid favorites and replace the file atomically under a lock. When the favorites store failed to load, no ID SHALL be dropped. The core crate SHALL ship a checked example.

A missing file SHALL mean nothing is folded and SHALL NOT create one. A malformed or oversized file SHALL be preserved under a `.corrupt` sibling name and treated as empty with a diagnostic. A file with a newer version SHALL be left untouched, and folding SHALL then last for the session only. A failed write SHALL keep the fold for the session and report a diagnostic. None of these SHALL affect favorites or navigation.

#### Scenario: Fold survives a restart
- **WHEN** group `Media` is folded and a new process opens the same favorites file
- **THEN** `Media` is folded and every other group is unfolded

#### Scenario: Folding does not disturb an open edit
- **WHEN** a group is folded while a manager draft holds the current favorites revision
- **THEN** the favorites file bytes and revision are unchanged and saving the draft raises no conflict

#### Scenario: Saving more favorites never folds anything
- **WHEN** the collection grows from 40 to 200 favorites with no fold command
- **THEN** every group is still unfolded

#### Scenario: Two processes fold different groups
- **WHEN** two processes that loaded the same file each fold a different group
- **THEN** a fresh load has both groups folded
