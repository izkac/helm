# vfs-provider Specification

## Purpose
TBD - created by archiving change phase-0-bedrock. Update Purpose after archive.

## Requirements

### Requirement: VPath round-trip
`VPath` segments SHALL be `VfsName`s (OS-string backed). `VPath` MUST satisfy `parse(display(p)) == p` for all paths whose segments are valid UTF-8, and MUST support constructing paths with non-UTF-8 segments via `VPath::from_os_path` and `push`, preserving the exact OS bytes for provider operations.

#### Scenario: Property holds
- **WHEN** property tests generate valid UTF-8 `VPath` values
- **THEN** parsing the displayed form yields an equal path

#### Scenario: Non-UTF-8 segment preserved
- **WHEN** a `VPath` is built via `from_os_path` from an OS path containing a non-UTF-8 segment
- **THEN** the segment's exact `OsStr` is recoverable from the path and display is lossy UTF-8

### Requirement: Full VfsProvider method set
`VfsProvider` SHALL declare the ARCHITECTURE §5.2 method set (`list`, `metadata`, `read`, `write`, `mkdir`, `delete`, `rename`, `watch`, `capabilities`). The trait SHALL remain synchronous and object-safe; `DirEntry.name` SHALL be a `VfsName`.

The write-side methods SHALL carry **normative semantics** on the trait — atomic publish, overwrite behaviour, and error taxonomy — rather than existing only as signatures that default to `Unsupported`. Two providers implementing the same signature to different semantics is indistinguishable from a correct implementation until it corrupts data, so the contract lives with the declaration and is verified by the shared conformance suite (see the `vfs-write` capability).

`Capabilities` flags SHALL be obligations rather than hints: a flag reported true means the operation is implemented and honours the documented contract.

#### Scenario: Unsupported ops are typed errors
- **WHEN** a caller invokes a method the provider does not implement
- **THEN** the call returns `VfsError::Unsupported { op }` and MUST NOT panic

#### Scenario: A true capability flag implies contract compliance
- **WHEN** a provider reports a write-side capability as true
- **THEN** that operation passes the shared conformance suite for that provider

#### Scenario: Write-side semantics are documented with the trait
- **WHEN** an implementer reads the trait
- **THEN** each write-side method states its atomicity, its behaviour when the target exists, and which typed errors it returns — sufficient to implement a new provider without reading an existing one

### Requirement: VfsName exact round-trip with lossy display
`quickthorn-vfs` SHALL provide a `VfsName` type retaining a platform-native name with total ordering, exact `as_os_str()` round-trip for operations, and a cached-free `display()` producing lossy UTF-8 for presentation. Native names SHALL be immutable shared values: cloning a captured name SHALL share its native storage instead of allocating another native string. Equality, ordering and hashing SHALL depend on the native value, and a clone SHALL retain that value after its original owner is dropped.

#### Scenario: Exact bytes preserved
- **WHEN** a `VfsName` is created from a non-UTF-8 `OsStr`
- **THEN** `as_os_str()` returns the identical value and `display()` returns a lossy UTF-8 string

#### Scenario: Captured names share storage
- **WHEN** a listed native name is cloned into a large chosen set
- **THEN** those clones share the native name storage and preserve the exact value after the listing's owner is dropped

#### Scenario: Ownership does not affect value semantics
- **WHEN** equal and distinct native names are constructed and cloned
- **THEN** equality, total ordering and map-key hashing depend on their native values rather than storage addresses

### Requirement: MountTable prefix resolution
`quickthorn-vfs` SHALL provide a `MountTable` that resolves a `VPath` to `(provider, provider-relative VPath)` by longest mount-point prefix. Resolution of a path with no matching mount MUST return a typed error, not panic. The platform-local mount set SHALL be built from `quickthorn-platform` drive enumeration rather than probed by `MountTable` itself, and MUST NOT perform filesystem probing on each resolution call.

#### Scenario: Longest prefix wins
- **WHEN** mounts exist at `/` and `/mnt/zip` and `/mnt/zip/photos/a.jpg` is resolved
- **THEN** the `/mnt/zip` provider is selected with relative path `/photos/a.jpg`

#### Scenario: Root mount resolves everything
- **WHEN** only a root mount is registered
- **THEN** any absolute `VPath` resolves to that provider with the full path as relative

#### Scenario: Mount set comes from quickthorn-platform
- **WHEN** the platform-local mount table is constructed
- **THEN** its mount roots are those reported by `quickthorn-platform` drive enumeration

#### Scenario: Resolution does not probe the filesystem
- **WHEN** many paths are resolved in succession against the platform-local mount table
- **THEN** no per-resolution filesystem existence probing of candidate drive roots occurs

#### Scenario: Errors name the full path
- **WHEN** a provider mounted at `/C` reports that `/work/a.txt` does not exist
- **THEN** the mounted facade reports `/C/work/a.txt`, the path the caller asked for

### Requirement: Metadata carries file type and hidden flag
`Metadata` SHALL expose a `FileType` distinguishing `File`, `Dir`, and `Symlink` (with optional target kind, representing broken links), plus `size`, `mtime`, and `is_hidden`. `Metadata` SHALL also expose `attributes` with three tri-state flags, `readonly`, `system` and `executable`, each known-true, known-false or unknown. A provider SHALL fill an attribute only from data its listing or metadata call already obtained: the Windows directory record's attribute bits (read-only, system), the Unix mode from the `lstat` the local provider already performs (read-only when no write bit is set; executable for files with any execute bit), and SFTP permissions when the server returns them. A provider MUST NOT add a system call, request or file open to learn an attribute. Attributes a provider cannot learn this way SHALL be unknown.

#### Scenario: Symlink type representable
- **WHEN** a provider yields a symlink entry whose target is missing
- **THEN** the metadata's file type is `Symlink` with no target kind

#### Scenario: Windows attributes come from the directory record
- **WHEN** the local provider lists a Windows directory containing a read-only file and a system file
- **THEN** their metadata reports `readonly` and `system` as known-true, `executable` as unknown, and no per-entry call is added to the listing

#### Scenario: Unix mode fills read-only and executable
- **WHEN** the local provider lists a Unix directory containing a file with mode `0o555` and a file with mode `0o644`
- **THEN** the first reports `readonly` true and `executable` true, the second reports both false, and `system` is unknown for both

#### Scenario: Unknown where the provider cannot tell
- **WHEN** an archive provider lists entries
- **THEN** every attribute flag is unknown

#### Scenario: An entry deleted while its folder is being listed
- **WHEN** an entry is deleted after the local provider read its name but before it read its metadata
- **THEN** the listing leaves that entry out, reports no error for it, and yields every other entry

### Requirement: Channel-backed cancellable WatchStream
`WatchStream` SHALL be backed by a channel supporting blocking `recv` and non-blocking `try_recv`, and SHALL carry a cancellation guard whose drop terminates the stream. Debouncing MUST NOT be performed by providers.

#### Scenario: try_recv on empty stream
- **WHEN** `try_recv` is called with no pending events
- **THEN** it returns without blocking and the stream remains usable

### Requirement: Mounted facade capabilities are path-honest
`MountedProvider` (or the shared mounted facade over a mount table) SHALL expose a path-scoped capability query that returns the capabilities of the provider selected by resolving that path. The pathless `VfsProvider::capabilities` method on that facade SHALL NOT report the first mount alone when multiple mounts exist; it SHALL report a conservative aggregate (intersection of registered mounts) so callers never assume a capability that some reachable mount lacks.

#### Scenario: Path-scoped caps match archive mount
- **WHEN** a local mount and a zip mount are registered and capabilities are queried for a path under the zip mount
- **THEN** the path-scoped result reports the zip provider’s capabilities (including `watch: false`)

#### Scenario: Pathless caps do not claim first-mount-only
- **WHEN** mounts with differing capability flags are registered
- **THEN** pathless `capabilities()` does not equal solely the first mount’s flags whenever another mount has a stricter set

### Requirement: Mount table supports unmount
`MountTable` SHALL allow removing a previously registered mount by its mount-point `VPath` so archive auto-mounts can be torn down when unused.

#### Scenario: Unmount removes prefix
- **WHEN** a mount at `/data/backup.zip` is unmounted
- **THEN** resolving `/data/backup.zip/photos` no longer selects that archive provider (it resolves via a shorter prefix or returns `NoMount` as appropriate)

### Requirement: SFTP is a first-class reduced-capability provider
An SFTP-backed provider SHALL participate in `MountTable` resolution like any other
`VfsProvider`. Callers MUST branch on `Capabilities`, not provider type. Missing
watch MUST degrade to manual refresh semantics already defined for non-watch providers.
Write, mkdir, delete, and rename MUST be advertised when implemented so the
operation engine can schedule ordinary copy/move/delete jobs against SFTP mounts.

#### Scenario: Capabilities drive UI not type switches
- **WHEN** a frontend inspects capabilities at an SFTP mount path
- **THEN** it observes list/metadata/read/write/mkdir/delete/rename (and watch false)
  without requiring an `if sftp` branch in product logic

#### Scenario: Engine copies using capabilities only
- **WHEN** a copy job targets a path on an SFTP mount
- **THEN** the engine uses `VfsProvider` read/write through the mount table without
  a provider-type special case

### Requirement: Optional same-provider fast copy
`VfsProvider` SHALL offer an optional same-provider fast-copy operation whose
default implementation reports unsupported, advertised through `Capabilities`.
The operation copies a source file into a staged destination artefact in bounded
segments, reporting progress per segment. Providers that do not implement it are
unaffected; the mounted facade SHALL remain path-honest, advertising fast copy
only where the resolved backing provider advertises it.

#### Scenario: Default is unsupported
- **WHEN** a provider without a fast-copy implementation is asked for its capabilities
- **THEN** fast copy is not advertised and callers negotiate the generic streaming path

#### Scenario: Mounted facade stays path-honest
- **WHEN** a mount table resolves a path to a provider that does not advertise fast copy
- **THEN** the facade does not advertise fast copy for that path even if another mounted provider does

### Requirement: Provider identity resolves with the serving mount
`quickthorn_vfs::ProviderKind` SHALL be `#[non_exhaustive]` with `Unknown`, `Local`, `Sftp`, `Archive`, and `Virtual`. `VfsProvider::kind()` SHALL have a source-compatible `Unknown` default; production Local/SFTP/archive providers and Fake SHALL override it, with Fake reporting `Virtual`. MountTable SHALL resolve kind with the same longest segment-prefix rule used to resolve the serving provider.

#### Scenario: Longest mount determines provider kind
- **WHEN** overlapping mounts cover a logical path
- **THEN** provider identity comes from the longest matching mount rather than registration order or frontend path inspection

#### Scenario: Unclassified provider remains representable
- **WHEN** a provider does not override the default identity method
- **THEN** its kind is `Unknown`, while Fake explicitly reports `Virtual`

### Requirement: Providers expose safe mutation proofs when available
A provider MAY expose an opaque serializable proof for an entry, but SHALL
claim proof support only when comparison changes for content mutation and for
the directory child-set mutation relevant to a destructive inverse. An
unsupported proof MUST make that destructive inverse unavailable; size and
second-resolution mtime alone MUST NOT be treated as sufficient proof.

#### Scenario: Same-size edit invalidates proof
- **WHEN** a provider-supported file is changed to different bytes with the same size
- **THEN** comparison with the proof recorded before that edit reports stale

#### Scenario: Unsupported proof is explicit
- **WHEN** a provider cannot supply the required proof without violating its contract
- **THEN** it reports proof unsupported rather than returning a weak token

### Requirement: Undo backups are hidden and addressed by exact tag
Providers SHALL support journal-tagged sibling backup paths needed for safe
overwrite reversal wherever they advertise overwrite undo. Normal listings
MUST hide well-formed Quickthorn internal backup entries. Recovery and cleanup MUST
address the exact recorded tag and MUST NOT delete by prefix or wildcard.

#### Scenario: Backup does not appear in listing
- **WHEN** an overwritten destination is retained under its journal-owned backup tag
- **THEN** an ordinary listing of the parent does not expose that backup as a user entry

#### Scenario: Lookalike path is preserved
- **WHEN** a user entry resembles an undo-backup prefix but has no exact journal-owned tag
- **THEN** cleanup and recovery leave it untouched

### Requirement: Native handoff path projection is lexical
Providers MAY project a virtual path to an exact native path for file handoffs. This projection SHALL perform only path translation and MUST NOT probe the filesystem, ownership markers, existence, permissions or file contents. Its default SHALL be Unsupported. Mounted providers SHALL delegate to the serving provider's lexical projection. A projected path SHALL NOT imply permission or existence; operation workers SHALL retain normal provider validation before accessing it.

#### Scenario: Special filenames do not cause native reads
- **WHEN** a handoff projects a local path resembling an internal undo backup
- **THEN** it produces the exact lexical path without reading an ownership marker

#### Scenario: Unsupported provider cannot silently probe
- **WHEN** a provider implements ordinary native path resolution but not lexical projection
- **THEN** a handoff reports projection unsupported rather than falling back to a method that may access storage

### Requirement: Listing metadata can carry verified object identity

Provider metadata MAY include bounded opaque object identity evidence. When supplied, the evidence SHALL survive an in-place rename and distinguish a replacement object from the original. Providers unable to establish this continuity SHALL supply no evidence. Listing workers SHALL carry the evidence into core's internal listing state without adding synchronous provider reads to pane commands or exposing object identity in frontend row payloads. Rename cursor reconciliation SHALL require matching source and destination evidence; absent or mismatched evidence SHALL NOT be treated as a verified rename destination.

#### Scenario: Rename preserves identity
- **WHEN** a provider with identity support renames a file within its directory
- **THEN** the destination metadata carries the same identity as the captured source and the confirmed rename can retain its cursor

#### Scenario: Replacement is a different object
- **WHEN** another object replaces the rename destination before reconciliation observes its metadata
- **THEN** its identity differs and reconciliation does not follow it as the renamed source

#### Scenario: Unsupported identity stays explicit
- **WHEN** a provider or filesystem cannot supply usable identity evidence
- **THEN** metadata carries no evidence and reconciliation declines to claim verified rename continuity

### Requirement: Transfer measurement scopes follow serving routes
Providers SHALL expose a process-local measurement scope without filesystem I/O. A routing provider SHALL include its routing revision and serving provider's scope, including nested routing. Ordinary files served by the same unchanged route SHALL share a scope. These scopes SHALL NOT authorize mutations, recovery or Undo.

#### Scenario: Route changes invalidate old samples
- **WHEN** a mount is added, removed or changed beneath a routing provider
- **THEN** transfer measurement observes a changed scope and does not reuse the earlier route's interval

#### Scenario: Measuring a route does not probe storage
- **WHEN** scopes are read for two children of the same unchanged serving route
- **THEN** the scopes agree and no metadata, read or write operation runs

### Requirement: Optional operation-scoped identity observations
Providers SHALL offer an optional object-identity observation separate from cheap listing metadata. Its default SHALL use metadata identity, and unsupported identity SHALL remain absent. Mounted providers SHALL delegate the exact provider-relative path. Native Windows observations SHALL use a no-follow attribute handle and a rename-stable volume/file identity. Observations SHALL NOT authorize filesystem mutations or add per-entry work to ordinary enumeration.

#### Scenario: An explicit arrival has native identity evidence
- **WHEN** a local rename or mkdir needs cursor continuity while the fast listing omitted identity
- **THEN** a bounded operation-scoped observation supplies identity without enriching the whole directory

### Requirement: Optional staged read-back before publication
`VfsProvider` SHALL advertise an optional `staged_readback` capability, false by default and path-honest through the mounted facade. A provider advertising it SHALL implement `WriteHandle::finish_after_check(check)`. The provider makes the accepted, staged bytes readable as a bounded chunk stream, passes that stream to the caller's check, and publishes atomically only if the check returns a match. A mismatch, a read error, an interrupt from the check, or any provider failure SHALL abandon the staged artefact and leave the destination exactly as it was. Publication after a match SHALL give the same guarantees and proof as `finish_with_proof`, including no-overwrite and backup semantics. Read-back SHALL NOT expose the staging name in listings. A handle poisoned by a failed write SHALL refuse `finish_after_check` without reading.

#### Scenario: Default is unsupported
- **WHEN** a provider without a read-back implementation is asked for its capabilities
- **THEN** `staged_readback` is false, and `finish_after_check` reports unsupported without publishing

#### Scenario: Local staged bytes are read back before publish
- **WHEN** `LocalProvider` writes a file and the check reads every staged byte and returns a match
- **THEN** the destination is published with exactly those bytes, and the check observed the staged content before the destination existed

#### Scenario: A rejected check publishes nothing
- **WHEN** the check returns a mismatch for a write that would replace an existing file
- **THEN** the existing file is unchanged and no staging artefact remains

#### Scenario: SFTP reads the remote staging file
- **WHEN** the SFTP provider finishes a write with a check against the test SFTP fixture
- **THEN** the check receives the remote staged bytes, and the final path appears only after a match

### Requirement: Providers optionally create links per kind
`VfsProvider` SHALL offer optional `create_link(link, kind, target)` for `LinkKind::{Symlink, Hardlink, Junction}`. The default implementation SHALL return `VfsError::Unsupported`. `Capabilities` SHALL carry one flag per kind (`create_symlink`, `create_hardlink`, `create_junction`), each defaulting to `false`. A true flag means the kind is implemented and passes the shared conformance suite. Conditions known only at call time (privilege, volume, file system) SHALL be typed errors, not capability changes. Creation SHALL fail with `AlreadyExists` and leave the occupant untouched when the link path is occupied. It SHALL never make a partly created link observable at the final name. On success it SHALL return the link's removal guard when the provider can prove link-node identity, and no guard otherwise. The mounted facade SHALL report these flags path-honestly from the serving provider, and archive providers SHALL report all three as `false`.

#### Scenario: Default provider refuses link creation
- **WHEN** `create_link` is called on a provider that does not override it
- **THEN** it returns `Unsupported` and all three link flags are false

#### Scenario: Mounted archive path reports no link kinds
- **WHEN** capabilities are queried for a path inside a mounted zip archive
- **THEN** `create_symlink`, `create_hardlink` and `create_junction` are all false

#### Scenario: Occupied link path is not replaced
- **WHEN** `create_link` targets a link path where a file already exists
- **THEN** it returns `AlreadyExists` and the existing file is byte-identical

### Requirement: Guarded link removal never follows the link
`VfsProvider` SHALL offer optional `remove_link_guarded(link, guard)`, which checks the guard and removes the link node as one provider call. It SHALL remove the node only if the path is still a link of the guarded kind with the guarded node identity. For a symbolic link or junction, the stored target SHALL also match the guard. For a hard link, the file SHALL still have at least two names. Otherwise it SHALL return a typed stale-state error and change nothing. Removal SHALL never be recursive and SHALL never follow the link, so nothing reachable through the link is read, changed or deleted. Providers without the operation SHALL return `Unsupported`.

#### Scenario: Junction removal leaves the target tree intact
- **WHEN** a guarded junction to a populated folder is removed
- **THEN** the junction is gone and every file under the target folder is unchanged

#### Scenario: Replaced link is not removed
- **WHEN** the link path now holds a real directory with the same name
- **THEN** removal returns the typed stale-state error and the directory and its contents remain

#### Scenario: Last name of a file is protected
- **WHEN** a hard link's original name was deleted, so the link is the file's only name
- **THEN** removal returns the typed stale-state error and the file remains
