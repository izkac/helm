# file-type-icons Specification

## Purpose
TBD - created by archiving change themed-file-icons. Update Purpose after archive.

## Requirements

### Requirement: Themed icons resolve from a name-derived type, never from the file
Quickthorn SHALL resolve ordinary file icons from a content type derived from the
**filename alone**, behind an injectable platform service. For ordinary file
types (all entries outside the bounded self-iconized allowlist), resolution
MUST NOT open, read, stat, or otherwise access the file it depicts, and MUST
NOT consult per-file associations, embedded resources, or file contents. The
per-type service SHALL be keyed by content type, so files sharing a type share
one resolution and one cache entry.

#### Scenario: A large directory of one type costs one lookup
- **WHEN** icons are resolved for a visible window containing many files of the
  same ordinary type
- **THEN** the per-type service is asked once for that type, and the number of
  resolutions is bounded by the window's distinct types rather than its file
  count

#### Scenario: Resolution touches no file
- **WHEN** a per-type icon is resolved for a name whose file does not exist, is
  unreadable, or would block on access
- **THEN** resolution still answers from the name, performing no filesystem
  access to that path

#### Scenario: Directories and extensionless names still answer
- **WHEN** a directory, a dotfile with no further dot, or a name with no
  extension is resolved
- **THEN** the service returns the platform's type-appropriate icon or an
  explicit no-icon answer, never an error that would leave a row without any
  icon

### Requirement: Availability and absence are explicit
The service SHALL report whether themed icon resolution is available on the
running system, based on a real check rather than a compile-time assumption, and
SHALL return an explicit "no themed icon for this type" answer distinct from a
failure. When the Windows shell returns only its generic unassociated-file
placeholder, the service SHALL first look for an icon that an installed program
registers for the extension: the extension's own class, then the programs in its
"open with" list. That lookup SHALL use the extension alone and read icon
resources from local drives only. Absence of a themed icon SHALL be ordinary operation and MUST NOT be
surfaced to the user as an error. When the platform's shell returns only its
generic unassociated-file placeholder icon and no program registers one, the
service SHALL report explicit absence so callers fall back to Quickthorn's bundled
category artwork instead of showing a blank generic sheet.

#### Scenario: No usable icon theme
- **WHEN** the environment provides no usable icon theme
- **THEN** the service reports itself unavailable, rows keep their bundled
  artwork, and no error is presented to the user

#### Scenario: A type the theme cannot answer
- **WHEN** a type resolves to no themed icon
- **THEN** the service reports that absence distinctly from a failure, and the
  caller falls back to bundled artwork silently

#### Scenario: Unregistered extension on Windows falls back to bundled artwork
- **WHEN** a per-type icon is requested on Windows for an unregistered
  extension whose shell lookup produces only the system's generic
  unassociated-document icon
- **THEN** the service reports explicit absence rather than returning the blank
  generic sheet, and the caller falls back to Quickthorn's bundled artwork silently

#### Scenario: The default app is gone but another program registers an icon
- **WHEN** the shell answers `.epub` with the blank page because the chosen default app is no longer installed, and Calibre is in the extension's "open with" list with an icon
- **THEN** the service returns Calibre's icon

### Requirement: Delivered icon data is bounded and cached per type
Resolved icon data SHALL be bounded in retained bytes, not merely in entry count,
and SHALL be cached and delivered per content type. Concurrent requests for the
same type SHALL share one in-flight delivery, and resident results SHALL be
reused across panes. Evicted types MAY be resolved and delivered again; eviction
MUST NOT permanently disable enrichment for that type. Where the platform
offers a scalable form, it SHALL be preferred so that a larger configured icon
size does not degrade into an upscaled bitmap.

#### Scenario: Unusual variety cannot grow memory without limit
- **WHEN** windows are viewed containing many distinct file types in succession
- **THEN** retained icon data stays within its byte bound, with older entries
  evicted, and resolution continues to work afterwards

#### Scenario: One delivery per resident type
- **WHEN** several visible windows contain files of the same already-resolved
  type still resident in the shared cache
- **THEN** the icon data for that type is reused without another delivery

#### Scenario: Revisit a type after eviction
- **WHEN** a byte-bound eviction removed a previously seen type and it is shown again
- **THEN** it may be delivered again through one coalesced in-flight request, with
  immediate bundled or generic fallback while it resolves

#### Scenario: Frontend references cannot bypass the byte bound
- **WHEN** large images are delivered across many distinct visible types
- **THEN** the shared result cache, each pane cache, and each published artwork
  map enforce their own documented retained-byte limits, including keys and
  string representation, with entry limits also bounding absent results
- **AND** oversized answers keep fallback artwork and do not prevent later small
  images from being resolved

### Requirement: Bounded local-only per-file embedded icon resolution for self-iconized entries
Quickthorn SHALL provide an injectable per-file embedded icon service exclusively for
an explicit allowlist of self-iconized entry types whose artwork is carried by
the entry itself: `.exe`, `.lnk`, `.ico`, `.cur`, `.ani`, and `.scr` files on
Windows; `.app` bundles and `.icns` files on macOS; and `.desktop` files on
Linux. Entries outside this allowlist MUST NOT trigger per-file icon extraction
and SHALL remain on per-type resolution.

Per-file extraction SHALL operate only on verified local filesystem paths. It
MUST skip remote providers, archive virtual entries, network shares and remote
drives, and cloud-only offline placeholder files so browsing never stalls on
network storage or triggers on-demand cloud downloads.

#### Scenario: Windows executable shows its own embedded icon
- **WHEN** a local `.exe` file carrying an embedded icon resource is resolved
  through the per-file embedded icon service
- **THEN** the service returns that executable's own icon rather than the
  generic `.exe` type icon

#### Scenario: Non-allowlisted file type never triggers per-file extraction
- **WHEN** a local `.dll`, `.txt`, `.json`, or ordinary directory is presented
- **THEN** per-file embedded icon extraction is refused or skipped, and the
  entry uses only name-derived per-type or bundled artwork

#### Scenario: Remote, network, archive, and cloud-placeholder entries are skipped
- **WHEN** an allowlisted entry lives on a remote provider, inside an archive,
  on a network share or remote drive, or is marked as an offline/cloud-only
  placeholder
- **THEN** per-file extraction performs no file content read, reports explicit
  absence, and leaves the entry on its per-type or bundled icon

#### Scenario: Missing, corrupt, or iconless executable falls back cleanly
- **WHEN** an allowlisted local file cannot be read, is corrupt, or contains no
  embedded icon
- **THEN** the service reports explicit absence without surfacing an error, and
  the caller keeps the per-type or bundled icon

#### Scenario: A stuck shortcut does not hold back other icons
- **WHEN** resolving a shortcut's icon waits on a target that does not answer
- **THEN** per-type icons continue to resolve without waiting for it

### Requirement: Per-file embedded icon work is bounded, cancellable, and byte-cached
Per-file embedded icon extraction SHALL run off the directory listing and UI
threads inside a bounded background worker with a per-item deadline, and MUST
support cancelling queued work when the caller scrolls or navigates away.
Resolved per-file icons SHALL be cached in a byte-bounded LRU cache keyed by
path, file size, modification timestamp, and requested icon size, separate from
the per-type cache so browsing many self-iconized files cannot grow memory
without bound or evict ordinary per-type icons.

#### Scenario: Updated executable invalidates its cached icon
- **WHEN** a cached local executable is replaced so its file size or
  modification timestamp changes
- **THEN** the cache treats the new metadata tuple as a miss and resolves the
  updated icon

#### Scenario: Many distinct executables stay within the retained byte bound
- **WHEN** many distinct local executables are resolved in succession
- **THEN** retained per-file icon bytes stay within the configured byte bound
  via LRU eviction, ordinary per-type cache entries are unaffected, and
  resolution continues working after eviction

#### Scenario: Stale or timed-out extraction cannot stall navigation
- **WHEN** a caller cancels an in-flight batch on navigation or a native
  extraction exceeds its per-item deadline
- **THEN** queued work is skipped, the caller is released at the deadline with
  explicit fallback, and navigation remains responsive

### Requirement: Windows icon decoding preserves transparency for legacy masked icons
When extracting RGBA pixel data from a Windows icon handle whose color bitmap
contains no explicit per-pixel alpha channel, the platform adapter SHALL
composite the icon's monochrome transparency mask so visible icon pixels are
opaque and masked background pixels remain transparent.

#### Scenario: Legacy 1-bit masked Windows icon renders visibly
- **WHEN** a Windows icon bitmap has all-zero alpha bytes in its color buffer
  and a monochrome mask marking foreground pixels
- **THEN** decoded foreground pixels have full opacity (`255`) and masked
  background pixels remain transparent (`0`), rather than decoding as an
  entirely invisible image

### Requirement: Native icons match the displayed size
On Windows, per-type and shortcut lookups SHALL use the shell's small icon whenever it is at least as large as the requested size, and the large icon otherwise. Icons read from a program or icon file SHALL be requested at the exact size.

#### Scenario: A medium row at the system scale
- **WHEN** a type icon is requested at the size of the shell's small icon
- **THEN** the returned image has exactly that size rather than being a larger icon to shrink
