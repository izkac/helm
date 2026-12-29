# transfer-verify Specification

## Purpose
Optionally proves that each copied file's destination content equals the bytes Quickthorn read from its source, before the destination is published. Mismatches are reported per file and never leave a bad copy under the final name.

## Requirements

### Requirement: A copy or move can request verification
Copy, Move, CopyTo and MoveTo requests SHALL accept `verify: bool`. When it is true, every file item that transfers bytes SHALL be verified before publication. Folder creation, rename-based moves and items resolved as skipped SHALL be recorded as not needing verification, and SHALL NOT be counted as verified. When the request omits a choice, core SHALL use the `transfer.verify` setting.

#### Scenario: A rename-based move reports nothing to verify
- **WHEN** a verified move completes on one filesystem through rename
- **THEN** no bytes are read back, and the job reports zero verified files with the moved items marked as not needing verification

### Requirement: Verification compares streaming SHA-256 digests before publication
For a verified file item, the engine SHALL compute the SHA-256 digest of the source bytes as the generic copy loop reads them, without a second source read. It SHALL then ask the destination provider to read back the staged artefact through `finish_after_check`, hashing that stream in bounded chunks. It SHALL use the shared streaming hasher module, not a second implementation. The destination SHALL be published only when the two digests are equal. On a mismatch or read-back failure, the staged artefact SHALL be abandoned and the destination left exactly as it was before the item. No item SHALL load a whole file into memory.

#### Scenario: Matching copy publishes
- **WHEN** a verified copy of a 3 MiB file runs against FakeVfs
- **THEN** the destination holds the source bytes, the item is recorded as verified, and the FakeVfs read counters show one source read and one staged read-back

#### Scenario: A corrupted staged byte is never published
- **WHEN** FakeVfs flips one byte of the staged artefact before read-back during a verified copy to a free destination
- **THEN** no file exists at the destination, no staging artefact remains, and the item is recorded as failed with kind `verify_mismatch`

### Requirement: A verify failure changes nothing the user had
When verification of an item that would overwrite an occupant fails, the occupant SHALL be unchanged, no backup of it SHALL be taken, and the item SHALL contribute no undo effect. A verified copy-then-delete move SHALL delete its source only after a verified publication of that file; when that file is moved on its own, a failure or skip on another item of the job SHALL NOT keep its source. A folder moved as a whole by copy-then-delete SHALL keep all its sources when any of its files fails. Under the Ask error policy, a verify failure SHALL park the job with retry, skip, skip-all and abort available. Retry SHALL re-read the source in full. Under the continue and stop policies, the item SHALL be recorded failed, as with any item failure.

#### Scenario: Overwrite keeps the occupant on mismatch
- **WHEN** a verified copy under the Overwrite policy meets an occupant and the staged artefact is corrupted
- **THEN** the occupant's bytes are unchanged, no undo backup exists for it, and the job ends `CompletedWithErrors`

#### Scenario: Move keeps its source on mismatch
- **WHEN** a verified cross-provider move's read-back mismatches
- **THEN** the source file remains and the destination is absent

#### Scenario: An earlier mismatch does not keep a later moved source
- **WHEN** a verified overwrite move of two files runs under the Continue policy and the first file's read-back mismatches
- **THEN** the first source and its occupant are unchanged, the second destination holds the second source's bytes, and the second source is gone

#### Scenario: Retry after a transient mismatch succeeds
- **WHEN** a job submitted with the Ask error policy parks on `verify_mismatch` and the fault no longer applies
- **THEN** resolving with retry copies and verifies the item, and the job continues

### Requirement: Verified items do not use the provider fast path
A verified file item SHALL use the generic streaming copy loop even when the provider advertises fast copy, because a reflinked or offloaded copy is not written through Quickthorn and re-reading it proves nothing about a write. Unverified items SHALL keep the existing fast-path negotiation.

#### Scenario: Reflink-capable volume still writes the bytes when verifying
- **WHEN** a verified copy runs between two paths on a local provider advertising fast copy
- **THEN** the item reports the generic streaming mechanism and is read back before publication

### Requirement: Verification is available only where the destination supports read-back
Verification SHALL be offered only when the destination provider advertises staged read-back for the destination path. Otherwise, a request with `verify: true` SHALL be refused before a job exists, with a typed `verify_unavailable` reason naming the destination, and frontends SHALL show the option as unavailable with that reason. Local and SFTP destinations SHALL support it. Archive providers and any other provider that does not advertise the capability SHALL NOT in this change.

#### Scenario: Destination without read-back refuses verify
- **WHEN** a verified copy targets a FakeVfs mount configured without staged read-back
- **THEN** submission is refused with `verify_unavailable` and no job exists

#### Scenario: Mounted facade answers per path
- **WHEN** a mount table holds a local root and a provider without read-back
- **THEN** verify is offered for a destination under the local root and refused for one under the other provider

### Requirement: Verify outcomes are reported per job and per file
A verified job SHALL report fixed-size counts of files verified and files that failed verification. Per-file observation rows SHALL carry a `verifying` phase while reading back and a `verified` or `verify_failed` outcome. Verify failures SHALL be stored as ordinary recorded item failures with kind `verify_mismatch` or `verify_unreadable`, readable through the bounded failure window and kept in history.

#### Scenario: Mixed outcome in history
- **WHEN** a verified job of 10 files has one mismatch under the continue policy
- **THEN** history shows the job `CompletedWithErrors` with 9 verified and 1 verify failure naming the file

### Requirement: Verification is drivable from quickthorn-cli
`quickthorn-cli copy` and `quickthorn-cli move` SHALL accept `--verify` and `--no-verify`. Without either, the `transfer.verify` setting applies. With `--json`, the terminal summary SHALL include verified and verify-failed counts, and `jobs errors` SHALL list verify failures with their kinds.

#### Scenario: CLI verified copy
- **WHEN** `quickthorn-cli copy --queue Q --wait --verify --json SRC DST` copies a fixture tree
- **THEN** the exit code is 0, every destination file equals its source, and the JSON summary reports a verified count equal to the copied file count
