# fake-vfs-harness Specification

## Purpose
TBD - created by archiving change phase-0-bedrock. Update Purpose after archive.

## Requirements

### Requirement: FakeVfs from builder and TOML
`quickthorn-testkit` SHALL provide `FakeVfs` constructible via a declarative builder and a TOML fixture loader, implementing at least `list`, `metadata`, and `capabilities`, with entry names stored as `VfsName`s so fixtures can include non-UTF-8 names (builder API) on every host OS.

#### Scenario: Fixture lists children
- **WHEN** a TOML fixture defines a directory with named children
- **THEN** `FakeVfs::list` on that path returns those children

#### Scenario: Non-UTF-8 fixture name cross-platform
- **WHEN** a builder fixture adds an entry with a non-UTF-8 `VfsName`
- **THEN** `list` yields it with exact round-trip on any host OS

### Requirement: One fault-injection hook
`FakeVfs` SHALL support injecting faults on **any** provider operation for a given path — not `list` alone — and SHALL express *when* the fault fires rather than only *that* it does. The full schedule semantics live in the `fault-injection` capability; this requirement fixes that `FakeVfs` is the implementation carrying them.

The original single-hook form (a typed error on `list`, always) is superseded: it cannot express the failure shapes that prove rollback, because an operation failing before it does anything exercises far less than one failing halfway.

#### Scenario: Injected list error
- **WHEN** a test injects `Fault::Error` on a path and calls `list`
- **THEN** the result is a typed error and MUST NOT panic

#### Scenario: Injected write error
- **WHEN** a test injects a fault on `write` for a path and a caller writes there
- **THEN** the write fails with the scheduled typed error and MUST NOT panic

#### Scenario: A fault on one operation leaves others working
- **WHEN** a fault targets `write` on a path
- **THEN** `list`, `metadata` and `read` on that same path still succeed

### Requirement: Scripted watch streams
`FakeVfs` SHALL implement `watch` returning a scripted `WatchStream` — tests enqueue `Created`/`Modified`/`Deleted`/`Rescan` events (including bursts and drops) so engine debounce and patching are testable without `notify` or a real filesystem, under a deterministic stepped clock.

#### Scenario: Scripted burst drives debounce test
- **WHEN** a test scripts many events into a `FakeVfs` watch and steps the deterministic clock past the debounce window
- **THEN** the engine applies one coalesced patch batch

### Requirement: Hostile-filename fixture library
`quickthorn-testkit` SHALL ship a hostile-filename fixture set — unicode normalization pairs, emoji, newlines, trailing dots/spaces, reserved Windows names, case-collision pairs, non-UTF-8 bytes — each entry flagged with per-OS applicability, usable against both `FakeVfs` and real temp directories.

#### Scenario: Fixture applicability respected
- **WHEN** the hostile suite runs on an OS where a fixture name cannot exist
- **THEN** that fixture is skipped as inapplicable rather than failing

### Requirement: FakeVfs implements the write side in memory
`FakeVfs` SHALL implement `write`, `read`, `mkdir`, `delete` (both `DeleteMode`s) and `rename` entirely in memory, and SHALL pass the shared conformance suite. Behaviour SHALL be identical on every platform, so a test asserting write semantics gives the same result everywhere.

Without this, the operation engine could only be tested against a real disk — slow, order-dependent, and unable to produce `ENOSPC` at a chosen byte on demand.

#### Scenario: In-memory round trip
- **WHEN** content is written to a `FakeVfs` path and read back
- **THEN** the bytes match exactly

#### Scenario: Identical across platforms
- **WHEN** the conformance suite runs against `FakeVfs` on any supported OS
- **THEN** the results are identical, including for names the real filesystem would treat differently

### Requirement: FakeVfs supports abandon-and-inspect
`FakeVfs` SHALL support abandoning an in-flight write at a chosen point and inspecting exactly what the in-memory medium then contains, including whether any temporary artefact remains. This is the deterministic half of the `crash-simulation` capability.

#### Scenario: Abandoned write leaves the medium clean
- **WHEN** a `FakeVfs` write is abandoned after some bytes
- **THEN** no entry exists at the destination and no stray temporary is enumerable

### Requirement: The harness stays reviewable as it grows
`FakeVfs` is already large, and this change adds a write side, a fault scheduler and an abandonment mechanism. The implementation SHALL be organised so that no single file carries all of it; this project treats an oversized file as a smell, and the harness is the component whose correctness every other test depends on.

#### Scenario: Responsibilities are separable
- **WHEN** a reader looks for the fault scheduler
- **THEN** it is findable independently of the filesystem model and the fixture loader

### Requirement: Stress forest generator
`quickthorn-testkit` SHALL provide a stress forest generator materializing a nested
directory tree from a spec (total entry count, depth, fanout, seeded size
distribution mixing mostly-small files with occasional multi-megabyte ones),
deterministic for a given seed. The existing flat generator
(`materialize_stress_tree`) SHALL remain unchanged so bench calibration stays
comparable.

#### Scenario: Deterministic forest from a seed
- **WHEN** the same forest spec and seed are materialized twice
- **THEN** both trees have identical structure, names, and file sizes

#### Scenario: Spec controls scale and shape
- **WHEN** a spec requests N entries with depth D and fanout F
- **THEN** the materialized tree contains exactly N entries nested no deeper than D with directory fanout bounded by F

### Requirement: Process memory probe
`quickthorn-testkit` SHALL provide a process RSS probe usable from soak scenarios:
reading `/proc/self/status` on Linux and the platform equivalents on macOS and
Windows, returning a typed unavailable error where no mechanism exists rather than
a fabricated value.

#### Scenario: Probe returns plausible RSS
- **WHEN** the probe is read twice around a large deliberate allocation held live
- **THEN** both reads succeed on supported platforms and the second exceeds the first

#### Scenario: Unavailable probe is typed
- **WHEN** no supported mechanism exists on the host
- **THEN** the probe returns a typed unavailable error, never a default or zero value

### Requirement: FakeVfs supports staged read-back with corruption faults
FakeVfs SHALL implement staged read-back for its in-memory writes, advertised by default and switchable off per instance. It SHALL count staged read-back bytes separately from source reads. The fault-injection hook SHALL be able to corrupt a chosen byte of a staged artefact before read-back, and to fail read-back with a chosen error, so verification failures are reproducible without real storage.

#### Scenario: Corruption fault produces a mismatch
- **WHEN** a fault schedule corrupts byte 0 of the staged artefact for `/dst/a.bin` and a verified copy writes it
- **THEN** the check observes the corrupted byte and the destination is never published

#### Scenario: Read-back can be turned off
- **WHEN** a FakeVfs instance is built with staged read-back disabled
- **THEN** it does not advertise the capability, and a verified copy into it is refused before a job exists

### Requirement: Fixtures declare entry attributes
`FakeVfs` builder and TOML fixtures SHALL accept optional `readonly`, `system` and `executable` flags per entry, and SHALL report them through listing and metadata exactly as declared. An undeclared flag SHALL be reported as unknown, so tests can exercise every provider truth table without a real disk.

#### Scenario: Declared and undeclared attributes
- **WHEN** a TOML fixture declares `readonly = true` on `a.txt` and no attributes on `b.txt`
- **THEN** listing reports `a.txt` as known read-only with unknown system and executable flags, and `b.txt` with all three unknown

### Requirement: The testkit seeds fake trash inventories
`quickthorn-testkit` SHALL provide a `TrashFixture` that builds `FakeTrash` inventories from a builder or a TOML fixture. A fixture SHALL be able to contain:
- items with or without an original location and a deletion time;
- items "deleted by another app", which have no receipt;
- twins that share an original path;
- orphaned payloads and malformed records;
- per-source states: complete, partial, timed out, unreadable, not checked;
- injected restore and purge refusals, collisions and `CrossVolume`.

Fixture names and original paths SHALL be able to use the hostile-filename set. A stress generator SHALL produce at least 150,000 items deterministically. Every fixture SHALL behave identically on every host OS.

#### Scenario: Hostile names survive a restore round trip
- **WHEN** a fixture item with a non-UTF-8 name is listed and restored through core against FakeTrash and FakeVfs
- **THEN** the exact native name is restored, and the display text of a lossy alias never selects a different item

#### Scenario: Stress fixture is deterministic
- **WHEN** the stress generator is run twice with the same seed
- **THEN** both inventories have identical keys, order and deletion times

### Requirement: A scripted fake elevation port
`quickthorn-testkit` SHALL provide a `FakeElevationPort` implementing the `quickthorn-platform` elevation port. Tests SHALL be able to script its availability (available or any typed unavailable reason) and, per request, its consent outcome (approve, decline, consent unavailable, launch failure, helper refusal) and per-action behavior (perform, report a typed refusal, stop after N actions to simulate a crash). An approved request SHALL perform its actions on a privileged view of `FakeVfs` that ignores scripted access-denied faults but still enforces existence, fingerprints, links and no-replace rules, and SHALL record every manifest it received with its digest so tests can assert exactly what was requested. Consent latency and launch deadlines SHALL follow the stepped test clock.

#### Scenario: Approved fake retry bypasses only the access fault
- **WHEN** `FakeVfs` scripts access denied for writes into `/protected`, a copy into it fails, and the fake port approves the elevated retry
- **THEN** the file is published in `/protected` through the privileged view and the port records exactly one manifest with one `CopyFile` action

#### Scenario: Fingerprint checks still apply in the fake
- **WHEN** a test changes the source in `FakeVfs` after the manifest is built and the fake port approves
- **THEN** the action reports `Changed` and the destination is not created

#### Scenario: Expiry follows the test clock
- **WHEN** the fake port is scripted to answer consent after the launch deadline on the stepped clock
- **THEN** the request ends with `HelperRefused` naming expiry

### Requirement: FakeVfs models link nodes and link refusals
`FakeVfs` SHALL implement `create_link` and `remove_link_guarded` in memory for all three kinds. It SHALL hold symbolic links and junctions as link nodes with stored target text and node identity. Hard links SHALL be extra names for one node with a link count. Builders SHALL be able to switch off each kind's capability flag, and to assign items to separate volumes so cross-volume hard links fail with `CrossDevice`. The single fault-injection hook SHALL be able to make a link call fail with `PrivilegeRequired`, `Unsupported` or a generic I/O error. Link calls SHALL be counted separately so tests can assert that listing and the `LinkOptions` query create nothing.

#### Scenario: Injected privilege refusal reaches the job
- **WHEN** a FakeVfs fault makes symbolic-link creation fail with `PrivilegeRequired` and a create-link job runs
- **THEN** the item fails with that typed reason and no link node exists

#### Scenario: Hard link names share one node
- **WHEN** a hard link is created in FakeVfs and the original name is then deleted
- **THEN** the content stays readable through the link and the node's link count is one
