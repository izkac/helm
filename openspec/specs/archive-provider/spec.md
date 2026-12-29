# archive-provider Specification

## Purpose
Define how Quickthorn identifies and mounts archives, lists directories and reads members through the virtual file system.

## Requirements

### Requirement: Archive kind sniff from extension and magic
`quickthorn-vfs` SHALL provide an archive sniffer that maps an extension allowlist (at least `.zip`, `.tar`, `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar.zst`, `.tzst`, `.tar.bz2`, `.tbz2`, and `.iso`) to a candidate kind and confirms the kind by reading magic bytes from a `VfsProvider` at a file path. Compound `.tar.gz` / `.tgz`, `.tar.xz` / `.txz`, `.tar.zst` / `.tzst`, and `.tar.bz2` / `.tbz2` SHALL each be a single kind (not separate decompress-then-tar mounts). The `.iso` kind SHALL be confirmed by the ISO 9660 standard identifier `CD001` in the volume descriptor at sector 16. Sniffing SHALL run only when an archive is entered or opened; directory listings MUST classify archive candidates by name only and MUST NOT read file content for that purpose.

#### Scenario: Zip magic confirms zip
- **WHEN** a path ends with `.zip` and the file starts with the ZIP local-file or EOCD magic
- **THEN** the sniffer reports zip

#### Scenario: Extension match with wrong magic fails
- **WHEN** a path ends with `.zip` but the content is not a zip
- **THEN** the sniffer returns a typed error and does not report a kind

#### Scenario: Tar gzip is one kind
- **WHEN** a path ends with `.tar.gz` or `.tgz` and the content is gzip-compressed tar
- **THEN** the sniffer reports a single tar-gzip kind

#### Scenario: Compressed tar variants are one kind each
- **WHEN** paths ending with `.tar.xz`, `.txz`, `.tar.zst`, `.tzst`, `.tar.bz2`, and `.tbz2` carry xz, zstd, and bzip2 stream magic respectively
- **THEN** the sniffer reports tar-xz, tar-zstd, and tar-bzip2 kinds, and a `.tar.xz` path with zstd magic returns a typed error without reporting a kind

#### Scenario: ISO identifier confirms iso
- **WHEN** a path ends with `.iso` and bytes 32769..32774 are `CD001`
- **THEN** the sniffer reports iso, and an `.iso` path without that identifier returns a typed error

#### Scenario: Listing a folder of archives reads no archive bytes
- **WHEN** a directory containing `.tar.xz`, `.tar.zst`, and `.iso` files is listed
- **THEN** the provider records zero content reads of those files during the listing

### Requirement: Zip and tar archive providers
`quickthorn-vfs` SHALL provide `VfsProvider` implementations for zip and for tar/tar.gz that list members as a directory tree, stream member reads, and (for this capability) support write, mkdir, delete, and rename of members. `watch` SHALL be false. `atomic_publish` SHALL be true. Tar-family `list`, `metadata`, and `read` SHALL be served from the bounded member index (see "Tar-family reads use a bounded, cancellable member index") and MUST NOT hold the whole decompressed archive in memory; tar/tar.gz mutations keep rewrite-on-commit publish. Encrypted members SHALL return `VfsError::ArchivePasswordRequired` when no password is available from the mount's password source, `VfsError::ArchivePasswordRejected` when the supplied password fails verification, and a typed `ArchiveEncryptionUnsupported` refusal for unsupported encryption methods; unsupported format features SHALL return `VfsError::Unsupported` (or an equally typed refusal). None of these SHALL hang or panic.

#### Scenario: List and read a zip member
- **WHEN** a zip provider is opened over a fixture containing `photos/a.jpg`
- **THEN** listing the archive root and `photos/` yields those entries and reading `photos/a.jpg` returns the member bytes

#### Scenario: Zip members written with backslash separators nest
- **WHEN** a zip provider is opened over an archive whose member names use `\` separators (e.g. `docs\guide.md`, as PowerShell `Compress-Archive` writes them)
- **THEN** `\` is treated as `/`: the root lists a `docs` directory containing `guide.md`, implied parent directories are synthesized, and members named with `..` or a leading separator are not listed
- **AND** listed zip members carry a modification time: the extended-timestamp or NTFS extra field when present, otherwise the zone-less MS-DOS date/time read as UTC

#### Scenario: Watch is unsupported
- **WHEN** `watch` is called on an archive provider
- **THEN** the call returns `VfsError::Unsupported` and capabilities report `watch: false`

#### Scenario: Encrypted zip is refused
- **WHEN** the caller lists a zip whose members are encrypted and then reads one member while the password source holds no password for that archive
- **THEN** listing succeeds, the read returns `ArchivePasswordRequired` naming the archive and the encryption method, and the provider does not panic

#### Scenario: Tar member read does not buffer the archive
- **WHEN** a 64 MiB member is read from a 1 GiB `.tar.gz` fixture through a counting source
- **THEN** the provider's peak retained buffer stays within the index plus a fixed chunk budget, independent of archive size

#### Scenario: An XZ block exceeds the decoder memory budget
- **WHEN** any block in a `.tar.xz` needs more than 128 MiB of LZMA2 decoder memory, including in a concatenated stream
- **THEN** the provider returns a typed error before allocating the block's decoder

### Requirement: Rewrite-on-commit publish for archive mutations
Archive providers SHALL honour the vfs-write atomic-publish contract by staging a replacement archive and atomically replacing the archive file on the **parent** provider only when the write (or other mutating op) completes successfully. An abandoned or failed mutation MUST leave the original archive bytes unchanged and MUST NOT leave a partial archive observable at the archive file’s final name.

#### Scenario: Failed member write leaves original archive intact
- **WHEN** a write of a new member is abandoned or fails before publish
- **THEN** reading the archive file on the parent still yields the original archive content

#### Scenario: Successful mkdir is visible after publish
- **WHEN** `mkdir` completes inside an archive
- **THEN** a subsequent list through the archive provider shows the new directory and the parent archive file has been replaced atomically

### Requirement: Dynamic path-keyed archive mounts
A shared mount table used by the workspace and the operation engine SHALL support mounting an archive provider at the archive file’s absolute `VPath` and unmounting that prefix when no longer needed. Resolution SHALL continue to use longest whole-segment prefix so paths under the archive file resolve to the archive provider.

#### Scenario: Mount then resolve member path
- **WHEN** an archive is mounted at `/data/backup.zip` and `/data/backup.zip/photos/a.jpg` is resolved
- **THEN** the archive provider is selected with a relative path for `photos/a.jpg`

#### Scenario: Nested archive mount
- **WHEN** an inner archive file inside an outer archive is mounted at its absolute `VPath`
- **THEN** paths under the inner mount resolve to the inner provider without disturbing the outer mount

### Requirement: Trash inside an archive deletes the member
Deleting or trashing a path whose resolved provider is an archive provider SHALL remove the archive member (permanent delete of that member) rather than invoking OS trash via `to_os_path`.

#### Scenario: Delete member does not require OS path
- **WHEN** `delete` runs on a path inside a mounted archive
- **THEN** the member is removed from the archive on successful publish and `to_os_path` is not required for success

### Requirement: Malformed archives never panic
Parsing or listing a truncated, hostile, or corrupted archive MUST return a typed `VfsError` and MUST NOT panic. A fuzz corpus and `cargo-fuzz` targets for zip, tar, tar-xz, tar-zstd, tar-bzip2, and iso parsing SHALL exist so continuous fuzzing can exercise this obligation. Encrypted-archive parsing with a wrong or truncated password input MUST likewise return a typed error.

#### Scenario: Truncated zip list fails typed
- **WHEN** `list` is invoked on a truncated zip fixture
- **THEN** the call returns a typed error and the process remains alive

#### Scenario: Hostile ISO directory record fails typed
- **WHEN** `list` is invoked on an ISO fixture whose directory record length points past the extent or loops to its own sector
- **THEN** the call returns a typed error without unbounded reads and the process remains alive

#### Scenario: Truncated compressed tar index fails typed
- **WHEN** the member index is built over a `.tar.xz` fixture truncated mid-stream
- **THEN** the build returns a typed corrupt-archive error, no partial index is retained, and the process remains alive

#### Scenario: The tar index worker unwinds
- **WHEN** the tar index worker unwinds while calls are waiting for it
- **THEN** all joined calls receive a typed I/O error, no partial index is published, and a later call can retry

### Requirement: SevenZ read-only archive provider
`quickthorn-vfs` SHALL provide a `VfsProvider` for 7z archives that lists members as a directory tree and streams member reads. `write`, `mkdir`, `delete`, and `rename` SHALL return `VfsError::Unsupported`. `watch` SHALL be false. AES-256 encrypted members and AES-256 encrypted headers SHALL be readable when the mount's password source supplies the correct password. Without one, the provider SHALL return `ArchivePasswordRequired` (scope `Headers` when the member list itself is encrypted, `Members` otherwise); a password that fails header or member verification SHALL return `ArchivePasswordRejected`. Unsupported 7z features SHALL return a typed refusal without panicking.

#### Scenario: List and read a 7z member
- **WHEN** a 7z provider is opened over a fixture containing `docs/readme.txt`
- **THEN** listing the archive root and `docs/` yields those entries and reading `docs/readme.txt` returns the member bytes

#### Scenario: Write into 7z is unsupported
- **WHEN** `write` is called on a path inside a 7z provider
- **THEN** the call returns `VfsError::Unsupported`

#### Scenario: Header-encrypted 7z needs a password to list
- **WHEN** a 7z fixture with encrypted headers is listed with an empty password source
- **THEN** the list returns `ArchivePasswordRequired` with scope `Headers`, and after the source supplies the fixture password the same list yields the members

#### Scenario: Wrong 7z password is rejected typed
- **WHEN** the password source supplies a wrong password for an encrypted 7z member read
- **THEN** the read returns `ArchivePasswordRejected`, the source is told the password was rejected, and no member bytes are returned as valid content

### Requirement: Rar read-only provider behind unrar feature
When the `unrar` Cargo feature of `quickthorn-vfs` is enabled, `quickthorn-vfs` SHALL provide a read-only rar archive provider with the same capability shape as 7z (list/read only; mutations Unsupported; watch false). The `unrar` feature SHALL default to **off**. When the feature is off, `.rar` MUST NOT be treated as an enterable archive allowlist hit (sniff/enter refuse with a typed error).

#### Scenario: Feature off refuses rar enter allowlist
- **WHEN** the default build (no `unrar` feature) considers a path ending in `.rar`
- **THEN** the path is not an allowlisted enterable archive (or sniff/enter returns a typed refusal)

#### Scenario: Feature on lists a rar member
- **WHEN** built with `unrar` and a rar provider is opened over a fixture with a readable member
- **THEN** listing and reading that member succeeds without panic

### Requirement: Sniffer recognizes 7z and feature-gated rar
The archive sniffer SHALL map `.7z` (with confirming magic) to a sevenz kind. When the `unrar` feature is enabled, it SHALL map `.rar` (with confirming magic) to a rar kind. Wrong magic MUST yield a typed error without reporting a kind.

#### Scenario: 7z magic confirms
- **WHEN** a path ends with `.7z` and content matches 7z magic
- **THEN** the sniffer reports sevenz

#### Scenario: Wrong 7z magic fails
- **WHEN** a path ends with `.7z` but content is not 7z
- **THEN** the sniffer returns a typed error and does not report a kind

### Requirement: Compressed tar archive providers are read-only
`quickthorn-vfs` SHALL provide tar-xz, tar-zstd, and tar-bzip2 archive providers with the same listing and read behaviour as tar/tar.gz. Their `write`, `mkdir`, `delete`, and `rename` SHALL return `VfsError::Unsupported`; `watch` SHALL be false.

#### Scenario: List and read a tar.zst member
- **WHEN** a tar-zstd provider is opened over a fixture containing `src/main.rs`
- **THEN** listing the archive root and `src/` yields those entries and reading `src/main.rs` returns the member bytes

#### Scenario: Mutation inside tar.xz is unsupported
- **WHEN** `mkdir` is called on a path inside a tar-xz provider
- **THEN** the call returns `VfsError::Unsupported` and the archive file is not rewritten

### Requirement: Tar-family reads use a bounded, cancellable member index
Every tar-family provider SHALL build, on first `list`, `metadata`, or `read`, a member index by one streaming decode pass that records each member's path, type, size, modification time, and decompressed data offset without retaining member data. GNU long names and PAX path/size/mtime records SHALL be honoured. The index SHALL be cached per mount and rebuilt when the archive file's size or modification time changes. The build SHALL check cancellation at least every 64 KiB of decoded input, SHALL stop when no caller still waits for it, and SHALL publish progress (compressed bytes consumed, archive size, members found). The index SHALL hold at most 1,000,000 members and 256 MiB; exceeding either cap SHALL fail with a typed `ArchiveIndexLimit` naming the cap, and the provider MUST NOT present a partial listing. Member reads SHALL decode forward from the stream start or from the mount's forward cursor when it lies at or before the member's offset.

#### Scenario: Index is built once and reused
- **WHEN** the root and two subdirectories of a `.tar.xz` fixture are listed in sequence through a counting parent
- **THEN** the archive's compressed bytes are decoded exactly once and every listing is answered from the index

#### Scenario: Abandoned index build stops promptly
- **WHEN** the only listing waiting on an index build is cancelled while the build is in progress
- **THEN** the build stops within one further 64 KiB chunk, no partial index is cached, and a later listing starts a fresh build

#### Scenario: Member cap is a typed refusal
- **WHEN** a tar fixture contains more members than a test-lowered member cap
- **THEN** the listing returns `ArchiveIndexLimit` naming the member cap and lists no members

#### Scenario: In-order reads decode linearly
- **WHEN** three members of a `.tar.bz2` fixture are read in archive order
- **THEN** the total decoded bytes equal the offset of the last member's end, not the sum of each member's offset

#### Scenario: Changed archive file rebuilds the index
- **WHEN** the archive file is replaced with different content of a different size after its index was built
- **THEN** the next listing rebuilds the index and shows the new members

### Requirement: ISO image read-only provider
`quickthorn-vfs` SHALL provide a read-only `VfsProvider` for ISO 9660 images that lists directories on demand and streams file reads by seeking into the image. When a Joliet supplementary volume descriptor is present its names SHALL be used; otherwise primary-volume names SHALL be shown with the `;version` suffix removed. Multi-extent files, the hidden flag, and recording timestamps (with their GMT offset) SHALL be honoured. `write`, `mkdir`, `delete`, `rename`, and `watch` SHALL return `VfsError::Unsupported`. A directory with more than 65,536 records SHALL be refused with a typed error. Images whose parent provider has no OS path SHALL be read through a bounded buffer of at most 128 MiB; larger such images SHALL be refused with a typed `ArchiveNeedsLocalFile` carrying the image size and the cap. When UDF volume recognition descriptors are present, the provider SHALL still serve the ISO 9660/Joliet tree and SHALL report `udf_present` in its archive status. Rock Ridge extensions and UDF content are not read.

#### Scenario: Joliet names are preferred
- **WHEN** an ISO fixture has primary name `README.TXT;1` and Joliet name `Read me first.txt` for the same file
- **THEN** listing the image root shows `Read me first.txt` and reading it returns the file bytes

#### Scenario: Multi-extent file reads whole
- **WHEN** an ISO fixture stores one file in two extents
- **THEN** the listed size is the sum of both extents and reading the file returns both extents in order

#### Scenario: Large non-local image is refused typed
- **WHEN** an ISO larger than the buffer cap is entered on a parent provider without an OS path
- **THEN** entering returns `ArchiveNeedsLocalFile` with the image size and cap, and no bytes beyond the sniff are read

#### Scenario: UDF bridge image reports the limit
- **WHEN** an ISO fixture contains both an ISO 9660 tree and UDF `NSR02` descriptors
- **THEN** listing shows the ISO 9660 tree and the archive status reports `udf_present: true`

#### Scenario: Listing reads only the requested directory
- **WHEN** one subdirectory of a large ISO fixture is listed through a counting byte source
- **THEN** the sectors read are the volume descriptors plus that directory's extent, not the whole image

### Requirement: Generation-keyed ZIP central-directory index and streaming local reads
`ZipArchiveProvider` MUST cache its parsed central-directory listing and member index keyed by the parent archive file's `(size, mtime)` stamp (invalidated on any archive mutation or parent file change) so repeated `list()` and `metadata()` calls do not re-read or re-parse the archive. For unencrypted members in local parent archives, `read()` MUST stream directly from a seekable file handle rather than loading the entire archive into memory.

#### Scenario: Repeated ZIP list and metadata calls reuse cached index and invalidate on change
- **WHEN** a caller invokes `list()` and `metadata()` multiple times against an unchanged ZIP archive
- **THEN** the central directory is parsed once and reused across calls
- **AND** modifying or replacing the archive file invalidates the cached index on the next access
