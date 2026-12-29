# file-split-combine Specification

## Purpose
Splits large files into fixed-size numbered parts with optional integrity manifests (`file.split`) and atomically recombines ordered parts with verification (`file.combine`).

## Requirements

### Requirement: SplitFile streams a file into fixed-size parts with safety bounds
Quickthorn SHALL expose `file.split` backed by `JobRequest::SplitFile` taking one regular source file, a destination directory, `part_size_bytes` (minimum 64 KiB), optional manifest format (`none`, `crc`, `sha256`), and `ConflictPolicy`. Jobs that would exceed the maximum safe part count (10,000 parts) MUST be refused before writing. Parts SHALL be named `<basename>.001`, `<basename>.002`, …, streamed in bounded chunks, and published atomically per part.

#### Scenario: Split creates exact-sized parts and a checksum manifest
- **WHEN** a 250 KiB file `movie.bin` is split with `part_size_bytes = 102400` and `manifest = sha256`
- **THEN** `movie.bin.001` (100 KiB), `movie.bin.002` (100 KiB), `movie.bin.003` (50 KiB), and `movie.bin.sha256` are created with matching bytes

#### Scenario: Excessive part count is refused before mutation
- **WHEN** `file.split` is requested with parameters yielding more than 10,000 parts
- **THEN** validation fails with a typed invalid-input error and no parts are created

### Requirement: CombineFiles reassembles ordered parts atomically with integrity check
Quickthorn SHALL expose `file.combine` backed by `JobRequest::CombineFiles` accepting either a `.001` starter path (auto-discovering contiguous `.001`..`.NNN` parts) or an explicit ordered part list, a destination path, and `ConflictPolicy`. All parts SHALL stream into one atomic publish handle. When a companion `.crc` or `.sha256` manifest is present and verification is enabled (default `true`), any checksum mismatch or unreadable part MUST fail the job before publish so no partial or corrupted destination file becomes observable.

#### Scenario: Combine round-trips split parts identically
- **WHEN** `file.combine` runs on `movie.bin.001` alongside `.002`, `.003`, and a valid manifest
- **THEN** the published destination file is byte-identical to the original 250 KiB `movie.bin`

#### Scenario: Corrupt part prevents destination publication
- **WHEN** `movie.bin.002` has a modified byte and `file.combine` runs with manifest verification enabled
- **THEN** the job fails with a typed checksum-mismatch error and no corrupted file is published at the destination
