## Purpose

Creates and verifies standard CRC32 (`.sfv`), MD5 (`.md5`), and SHA-256 (`.sha256`) checksum manifests as bounded, cancellable `quickthorn-ops` jobs across any readable VFS provider.

## ADDED Requirements

### Requirement: CreateChecksum generates standard checksum manifests atomically
Quickthorn SHALL expose `file.checksum_create` backed by a `CreateChecksum` engine job supporting `crc32` (`.sfv`), `md5` (`.md5`), and `sha256` (`.sha256`). It SHALL accept one or more source paths (expanding directories recursively when included), an algorithm, a mode (`combined_file` or `per_file`), a destination directory/name, and a `ConflictPolicy`. Manifest files SHALL be written atomically via `atomic_publish` with relative paths from the manifest directory, reporting byte progress and honouring cancellation without leaving partial manifests.

#### Scenario: Combined SHA-256 manifest is created for selected files
- **WHEN** `file.checksum_create` runs with `sha256` and `combined_file` over `a.bin` and `sub/b.bin`
- **THEN** the published `.sha256` file contains valid lowercase hex SHA-256 digests and relative paths for both files

#### Scenario: Per-file CRC32 creation writes one .sfv per source
- **WHEN** `file.checksum_create` runs with `crc32` and `per_file` over `a.bin` and `b.bin`
- **THEN** `a.bin.sfv` and `b.bin.sfv` are published atomically

### Requirement: VerifyChecksum validates manifests safely without path traversal
Quickthorn SHALL expose `file.checksum_verify` backed by a read-only `VerifyChecksum` engine job that parses `.sfv`, `.md5`, and `.sha256` manifests and streams each referenced file from the manifest's directory. Each entry SHALL be classified as `Ok`, `Mismatch`, `Missing`, `Unreadable`, or `InvalidPath`. Entries containing absolute paths or `..` traversal MUST be reported as `InvalidPath` and MUST NOT read outside the manifest's directory. Verification SHALL NOT disturb the global undo slot.

#### Scenario: Verification detects matching, mismatched, and missing files
- **WHEN** a `.sha256` manifest lists one intact file, one modified file, and one deleted file, and `file.checksum_verify` runs
- **THEN** the bounded verification summary reports 1 `Ok`, 1 `Mismatch`, and 1 `Missing` without panicking

#### Scenario: Traversal entry in untrusted manifest is refused
- **WHEN** a `.sha256` manifest references `../../etc/passwd`
- **THEN** that entry is classified as `InvalidPath` and no read is attempted outside the manifest directory
