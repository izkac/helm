# local-provider Specification

## Purpose
TBD - created by archiving change phase-1-vfs-listing. Update Purpose after archive.

## Requirements

### Requirement: Local provider lists real directories
`quickthorn_vfs::local::LocalProvider` SHALL implement `VfsProvider` over a root `PathBuf`, streaming directory entries with metadata taken from the directory enumeration itself (on Linux an `lstat` per entry, fanned out across a bounded worker pool because it dominates the cost of a large listing; on Windows the attributes, size and times the directory query already returns), with no *second* stat beyond symlink-target resolution, declaring `list`, `metadata`, and `watch` in its capabilities.

#### Scenario: Temp dir listed through the trait
- **WHEN** a test creates files and subdirectories in a temp dir and calls `list` through the `VfsProvider` trait
- **THEN** every created entry is yielded with correct name, file type, and size

#### Scenario: Enumeration streams
- **WHEN** `list` is called on a large directory
- **THEN** entries are yielded incrementally from the `ListingStream` without materializing the full directory first

### Requirement: Symlink-aware metadata
The local provider MUST report symlinks as symlinks (`symlink_metadata` semantics), including broken links, with the target kind resolved when the target exists.

#### Scenario: Broken symlink listed
- **WHEN** a directory contains a symlink whose target does not exist
- **THEN** `list` yields the entry as a symlink with no target kind, and MUST NOT fail the enumeration

#### Scenario: Symlink to directory
- **WHEN** a directory contains a symlink pointing at a directory
- **THEN** the entry's file type is symlink with directory target kind

### Requirement: Hidden flag mapping
The local provider SHALL set `is_hidden` for dotfiles on Unix and for entries carrying `FILE_ATTRIBUTE_HIDDEN` on Windows.

#### Scenario: Dotfile hidden on Unix
- **WHEN** a Unix directory contains `.config`
- **THEN** its metadata has `is_hidden = true`

### Requirement: Hostile filenames round-trip
The local provider MUST list and stat entries with hostile names — unicode normalization pairs, emoji, newlines, trailing dots/spaces (where the OS permits), and non-UTF-8 bytes on filesystems that allow them — returning names that round-trip exactly for use in subsequent operations. Fixtures carry per-OS applicability flags.

#### Scenario: Non-UTF-8 name on Linux
- **WHEN** a Linux test creates a file whose name is invalid UTF-8 bytes
- **THEN** `list` yields it with an exact-round-trip `VfsName` and `metadata` on that name succeeds

#### Scenario: Hostile fixture matrix green
- **WHEN** the hostile-filename fixture suite runs in CI on Linux, Windows, and macOS
- **THEN** every fixture applicable to that OS passes

### Requirement: Windows long paths
On Windows the local provider SHALL handle paths exceeding 260 characters (extended-length `\\?\` semantics) for `list` and `metadata`.

#### Scenario: Deep tree listed on Windows
- **WHEN** a Windows test builds a directory tree whose absolute paths exceed 260 characters
- **THEN** `list` and `metadata` succeed on the deep entries

### Requirement: Directory watch via notify
`LocalProvider::watch` SHALL return a channel-backed `WatchStream` of per-directory (non-recursive) events mapped to `Created`/`Modified`/`Deleted`, mapping ambiguous, coalesced, or overflowed backend events to `Rescan`, and dropping the underlying watcher when the stream's cancellation guard is dropped. The stream SHALL NOT report events for the provider's own staging names, which its `list` already hides (ADR-0014); a rename of a staging file onto its final name SHALL still report the final name as `Created`.

#### Scenario: Create event observed
- **WHEN** a watch is active on a temp dir and a file is created in it
- **THEN** the stream yields a `Created` (or `Rescan`) event for that directory within the test timeout

#### Scenario: Watch cancellation releases resources
- **WHEN** the `WatchStream`'s guard is dropped
- **THEN** the underlying `notify` watcher is dropped and the stream terminates

#### Scenario: Staging files are not reported
- **WHEN** a staging file is created in a watched directory, written, and renamed onto its final name
- **THEN** the stream yields no event naming the staging file and yields a `Created` event for the final name

### Requirement: Local provider implements the write side
`LocalProvider` SHALL implement `write`, `read`, `mkdir`, `delete` (both `DeleteMode`s) and `rename` against a real filesystem, reporting each through `Capabilities`, and SHALL pass the shared conformance suite.

#### Scenario: A file round-trips through the real filesystem
- **WHEN** content is written to a path and read back
- **THEN** the bytes match exactly, and the file exists on disk with that content

#### Scenario: Capabilities reflect the implemented set
- **WHEN** `capabilities()` is queried
- **THEN** the write-side flags it reports true are exactly those the conformance suite passes

### Requirement: Publish is atomic on a real filesystem
`LocalProvider` SHALL make a destination observable only when its content is complete, by writing to a temporary on the **same filesystem** as the destination and renaming into place. A temporary left by an abandoned write MUST NOT be observable as an ordinary entry at the destination's name. When the caller requested no-replace, the rename SHALL NOT replace an existing entry, using the platform's no-replace rename where one exists. On a filesystem without one, the provider SHALL first take the name by exclusively creating an empty file, which fails when an entry is already there, and then rename over that empty file; if that rename fails, the empty file is removed. File data SHALL NOT be forced to stable storage before the rename; the streaming path and every fast-copy mechanism behave alike in this.

Choosing the temporary's location is precisely why this obligation belongs to the provider: a rename is only atomic within a filesystem, and only the provider knows where the destination actually lives.

#### Scenario: An abandoned write leaves no file at the destination
- **WHEN** a write is abandoned partway
- **THEN** the destination path does not exist

#### Scenario: Overwriting preserves the original until completion
- **WHEN** a write replacing an existing file fails partway
- **THEN** the original file is still present with its original content

#### Scenario: An occupied destination is reported at publish
- **WHEN** a write that requested no-replace completes after a file appeared at its destination
- **THEN** the provider reports the occupied outcome, the existing file keeps its content, and the temporary is gone

#### Scenario: A filesystem without a no-replace rename still refuses an occupied name
- **WHEN** a no-replace write completes on a filesystem whose rename cannot refuse replacement
- **THEN** a free name receives the content, and an occupied one is reported with the existing file unchanged

### Requirement: Hostile filenames are written, not only listed
Every write-side operation SHALL be exercised against the hostile-filename fixture library, honouring its per-OS applicability flags. Creating such a name is a distinct problem from listing one: a name that enumerates correctly may be uncreatable, may be silently normalised, or may collide with an existing entry on a case-insensitive filesystem.

#### Scenario: A hostile name survives a write-read round trip
- **WHEN** a file is created whose name comes from the fixture library and is applicable to this OS, then listed and read back
- **THEN** the name round-trips exactly and the content matches

#### Scenario: A case-collision is not a silent overwrite
- **WHEN** a write targets a name differing only in case from an existing entry on a case-insensitive filesystem
- **THEN** the outcome matches the documented contract rather than silently replacing the other file

### Requirement: Windows long paths are supported on write
Write-side operations SHALL work for paths exceeding the legacy Windows length limit, consistent with the existing read-side handling.

#### Scenario: A long destination path is writable
- **WHEN** a file is written at a path longer than the legacy limit on Windows
- **THEN** the operation succeeds and the file is readable at that path

### Requirement: Local fast copy via platform mechanisms
`LocalProvider` SHALL implement the fast-copy operation using in-kernel platform
mechanisms — `copy_file_range` on Linux (attempting reflink first on capable
same-filesystem targets), `clonefile`/`copyfile` on macOS, `CopyFileExW` on
Windows — executed in bounded segments into the staged artefact, and SHALL report
which mechanism ran so measurements can name it. On Windows, a file no larger than a
measured cut-over on a local fixed drive MAY instead be copied by plain read and write
into the same staged artefact, because per-file setup of the kernel mechanism costs
more than it saves for small files; the report then names that mechanism honestly.
Network paths keep the kernel mechanism at every size. On Windows, a sparse file on a
local fixed drive of which at least an eighth is gaps SHALL be copied by its allocated
ranges only, leaving the same gaps in the copy, unless it has named streams, extended
attributes, encryption, is a link or is kept online by a cloud program. On Windows, a
large plain file between local solid-state NTFS drives MAY be copied by reading it with
several threads into the mapped pages of the staged artefact, but only when the caller
says that the source stays and while all such copies together fit in half of the free
memory; a move SHALL NOT be copied that way. Cross-device conditions (EXDEV)
and any runtime fast-path failure surface as a typed fallback signal, not as an
item error.

#### Scenario: Same-filesystem copy uses the kernel path
- **WHEN** a large file is fast-copied within one local filesystem
- **THEN** the copy completes via the platform mechanism into the staged artefact and the mechanism used is reported

#### Scenario: Cross-device falls back without error
- **WHEN** a fast copy hits a cross-device boundary (EXDEV) mid-negotiation
- **THEN** the operation reports the typed fallback signal and no error is recorded against the item

#### Scenario: A small local file on Windows is copied by read and write
- **WHEN** a file at or below the cut-over is fast-copied between local fixed-drive paths on Windows
- **THEN** it is written through the staged artefact and published atomically, the reported mechanism is read-and-write, and a file one byte larger is reported as the kernel mechanism

#### Scenario: A file with gaps keeps them
- **WHEN** a sparse file that is mostly gaps is fast-copied between local fixed-drive paths on Windows
- **THEN** the copy has the same bytes, length, last-write time and flags, its gaps take no space, and the reported mechanism is allocated-ranges

#### Scenario: A large file is copied through mapped pages
- **WHEN** a large plain file is fast-copied between local solid-state NTFS drives on Windows, the source stays and enough memory is free
- **THEN** the copy is staged and published like any other, has the same bytes, last-write time and flags, keeps a valid undo proof after Windows has written the pages, and the reported mechanism is mapped-pages

#### Scenario: A large file is moved to another drive
- **WHEN** the copy is half of a move, whose source is then deleted
- **THEN** the kernel mechanism copies it

### Requirement: Full-profile large-file fast copy meets the soak ratio
On the calibration host, `LocalProvider` fast copy SHALL achieve a large-file
engine/native throughput ratio of at least 0.95 for same-filesystem large
files (the soak gated mix: tens-of-MiB and above) when measured by
`soak copy-tree --profile full --check` at multiplier 1.0, without lowering
that budget and without abandoning staged-artefact publish or
segment-bounded cancel checks. Mechanism reporting (e.g. `CopyFileRange`)
SHALL remain accurate.

#### Scenario: Full-profile gated ratio is green on calibration host
- **WHEN** `quickthorn-cli soak copy-tree --profile full --check` runs on the
  calibration host with sufficient disk after this change
- **THEN** the gated large-file throughput ratio is at least 0.95 and the
  scenario outcome is pass (not fail on that metric)

#### Scenario: Staged publish and cancel bounds still hold
- **WHEN** a large local fast copy is cancelled mid-segment or completes
  normally
- **THEN** incomplete bytes are never published at the destination path and
  cancel still returns within the segment-bounded delay

### Requirement: Local provider runs independent items in parallel
`LocalProvider` SHALL report a parallel width greater than one, so independent local items of one job may run concurrently, and SHALL keep every publish obligation under that concurrency.

#### Scenario: Local provider reports parallel width
- **WHEN** a caller asks a `LocalProvider` how many independent items may run concurrently
- **THEN** it reports a width greater than one

### Requirement: Strict node metadata does not resolve link targets
The provider seam SHALL offer optional `metadata_no_follow` with a separate capability flag and a default unsupported implementation. LocalProvider SHALL sample the final node without following a symbolic link, junction or other link-type reparse point and SHALL NOT perform a following lookup to enrich its target kind. It SHALL NOT call ordinary enriched metadata and discard the target hint afterwards. Ordinary metadata and listing SHALL retain their existing symlink target-kind contract. MountedProvider SHALL delegate the strict operation by path and conservatively combine its capability; unsupported providers SHALL NOT fall back to ordinary metadata. FakeVfs SHALL implement and count the strict operation separately. Project discovery and below-root activation checks SHALL use only this strict probe.

#### Scenario: A project link target is never probed
- **WHEN** discovery or activation samples a symbolic link through strict metadata
- **THEN** the link node is reported without a following target lookup, and no target path or network location is contacted by that probe

#### Scenario: Ordinary metadata still enriches links
- **WHEN** an ordinary listing or metadata caller samples an existing symlink
- **THEN** its target-kind hints remain available according to the existing local-provider contract

#### Scenario: A provider lacks strict metadata
- **WHEN** strict metadata is requested from a provider that does not advertise it
- **THEN** it returns typed unsupported without falling back to enriched metadata

### Requirement: Bounded no-follow read of a small regular file
The local provider SHALL offer a bounded read of a small configuration file that opens the final path component without following a symbolic link or junction, confirms on the opened handle that the object is a regular file, never blocks on a FIFO, device or socket, and returns at most the requested limit plus one byte. A link, directory or special file SHALL return a typed refusal naming the path. Providers that do not implement this read SHALL report it unsupported through their capabilities rather than falling back to a following read, and the fake provider used by tests SHALL implement it with call counting.

#### Scenario: Final symlink is not followed
- **WHEN** the bounded read targets a path whose final component is a symbolic link to a regular file
- **THEN** it returns the typed link refusal and reads no bytes from the link target

#### Scenario: FIFO does not block
- **WHEN** the bounded read targets a named pipe on Unix
- **THEN** it returns the typed special-file refusal promptly without waiting for a writer

#### Scenario: Oversized file is cut at the limit
- **WHEN** a 1 MiB regular file is read with a 64 KiB limit
- **THEN** at most 64 KiB plus one byte is returned so the caller can report the size limit

### Requirement: Windows listings read directories in bulk
On Windows the local provider SHALL enumerate a directory with bulk directory queries that each return many entries (a buffer of about 1 MiB), SHALL NOT request 8.3 short names, and SHALL NOT issue a per-entry metadata request except to resolve a symlink's target kind. Each yielded entry MUST match what entry-by-entry enumeration of the same directory yields: name, file type (a symlink is a reparse point whose tag is a name surrogate; directory and file otherwise from the directory attribute), target kind, hidden flag, size and modification time. Entry order remains the filesystem's enumeration order.

#### Scenario: Large directory needs few queries
- **WHEN** a Windows test lists a directory of 5,000 entries through the bulk reader with its production buffer
- **THEN** all 5,000 entries are returned using at most one directory query per 256 entries plus one final query (the filesystem decides how many entries fit in each query, so the exact count varies by volume)

#### Scenario: Non-directory path fails synchronously
- **WHEN** `list` is called on a path that is a regular file on Windows
- **THEN** `list` returns the not-a-directory error itself and does not fall back to entry-by-entry enumeration

#### Scenario: Results match entry-by-entry enumeration
- **WHEN** a Windows directory holds files, subdirectories, a hidden entry, a file symlink, a directory symlink, a broken symlink, a junction, Unicode and long names, and more entries than one small test buffer holds
- **THEN** `list` yields the same set of entries with identical name, file type, target kind, hidden flag, size and modification time as entry-by-entry enumeration

#### Scenario: Unopenable directory fails synchronously
- **WHEN** `list` is called on a path that does not exist on Windows
- **THEN** `list` returns the not-found error itself rather than an empty or failing stream

### Requirement: Windows bulk listing falls back on refusing filesystems
When a filesystem refuses the first bulk directory query as unsupported (invalid parameter, not supported, or invalid function), the local provider SHALL list that directory with entry-by-entry enumeration instead of failing. Any other error SHALL be reported as it is today.

#### Scenario: Unsupported query falls back
- **WHEN** the first bulk query for a directory fails with an unsupported-query error
- **THEN** the directory is listed through entry-by-entry enumeration and its entries are yielded normally

#### Scenario: Other errors are not masked
- **WHEN** the first bulk query fails with access denied
- **THEN** the error is reported and no fallback enumeration is attempted

### Requirement: Local provider creates links with platform rules
`LocalProvider` SHALL implement `create_link` and `remove_link_guarded`. On Linux and macOS it SHALL create symbolic links with `symlink` and hard links with `link` without following the target, and SHALL report `create_junction: false`. On Windows it SHALL create symbolic links with `CreateSymbolicLinkW`, requesting unprivileged creation and setting the directory flag from the target's kind. It SHALL create hard links with `CreateHardLinkW`. It SHALL create junctions as mount-point reparse points holding the target's absolute local path, built under a journal-tagged hidden staging name and renamed into place without replacement. A failed or interrupted junction SHALL leave nothing at the final name, and its staging artefact SHALL be removable by exact tag. Platform errors SHALL map to typed errors: missing privilege for a Windows symbolic link to `PrivilegeRequired`, a hard link across volumes to `CrossDevice`, an existing link path to `AlreadyExists`, and a file system without link support to `Unsupported` naming that file system. A link guard SHALL be returned only where the provider already claims strong local identity (Linux, Windows NTFS).

#### Scenario: Windows symbolic link without privilege
- **WHEN** a symbolic link is created on Windows by a process without Developer Mode or the privilege
- **THEN** the call returns `PrivilegeRequired` and no entry exists at the link path

#### Scenario: Junction publish is all or nothing
- **WHEN** setting the junction's reparse data fails after the staging directory was created
- **THEN** no entry exists at the final link name and the tagged staging directory is removed

#### Scenario: Hard link shares the file
- **WHEN** a hard link is created on Linux or NTFS and then the file is written through its original name
- **THEN** reading the link yields the new bytes and both names report the same node identity

#### Scenario: Hard link on FAT32 is refused
- **WHEN** a hard link is requested on a FAT32 or exFAT volume
- **THEN** the call returns `Unsupported` naming the file system and nothing is created

### Requirement: Concurrent leaf mutations under shared/exclusive namespace lock
`LocalProvider` MUST allow concurrent execution of non-backup leaf mutations (`fast_copy` publish, `write` publish, `delete(Single)`, `delete(EmptyDirectory)`, `mkdir`, `discard_incomplete`) across parallel worker threads under a shared namespace lock, while serializing every undo-backup transition (`stash`, `restore`, `discard`, `delete_if_proof_matches`, `relocate_if_identity_matches`), `delete(Recursive)`, and `rename` under an exclusive namespace lock across threads and processes.

#### Scenario: Parallel leaf deletes and copies do not serialize on an exclusive mutex
- **WHEN** multiple worker threads delete distinct leaf files or publish distinct staged copies concurrently
- **THEN** they acquire the shared lock concurrently without blocking each other, while any concurrent exclusive backup or rename operation waits for active shared holders and reports contention.
