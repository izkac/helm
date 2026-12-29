# fault-injection Specification

## Purpose
TBD - created by archiving change phase-3a-i-write-path-harness. Update Purpose after archive.
## Requirements
### Requirement: Faults are scheduled, not flagged
The harness SHALL let a test describe **when** an operation fails, not merely that it does. At minimum: fail after *N* successful calls, fail after *N* bytes have been written, accept fewer bytes than offered (a short write), and delay an operation.

A single always-on error per path cannot express `ARCHITECTURE.md` §8.1's own examples — "`EACCES` on the third write, `ENOSPC` at byte 1 GB" — and those are exactly the shapes that prove rollback: an operation that fails before doing anything exercises far less than one that fails halfway.

#### Scenario: Failure after a given number of calls
- **WHEN** a fault is scheduled to fail the third call to an operation and that operation is invoked four times
- **THEN** the first two succeed, the third returns the scheduled typed error, and the harness reports the schedule as consumed

#### Scenario: Failure after a given number of bytes
- **WHEN** a fault is scheduled to fail after N bytes and a caller writes more than N
- **THEN** the write accepts N bytes and then returns the scheduled typed error

#### Scenario: A short write is distinguishable from a failure
- **WHEN** a fault schedules a short write
- **THEN** the operation reports accepting fewer bytes than offered and does **not** return an error, so a caller that ignores the accepted count is caught

### Requirement: Faults are scoped by path and operation kind
A scheduled fault SHALL apply to a named path **and** a named operation, so a test can fail `write` on one path while `read` and `metadata` on the same path still succeed. Scoping only by path would make it impossible to test a failure during a copy's write while its read proceeds normally.

#### Scenario: Only the targeted operation fails
- **WHEN** a fault targets `write` on a path and a caller reads that same path
- **THEN** the read succeeds

### Requirement: Faults fire deterministically
A scheduled fault MUST fire at the same point on every run, given the same sequence of operations. Firing points MUST NOT depend on wall-clock time, thread scheduling, or iteration order of an unordered collection.

A crash-safety suite that fails intermittently is worse than none: it gets re-run until green and then ignored. This project has twice paid to remove wall-clock-triggered flakes, and the tests this harness will carry are the ones whose failures matter most.

#### Scenario: Repeated runs fire identically
- **WHEN** the same fault schedule and the same operation sequence run repeatedly
- **THEN** the failure occurs at the identical call and byte offset every time

#### Scenario: Injected delay is driven by the test clock
- **WHEN** a fault schedules a delay
- **THEN** it advances only as the injected clock is stepped, and a test never waits on wall-clock time

### Requirement: Faults compose across a sequence
Faults SHALL be expressible over a sequence of operations, so a test can specify a failure on the second write of the fourth file. The operation engine's fault matrix will need exactly this shape, and retrofitting it later would mean rewriting every test written before it.

#### Scenario: A fault targets one occurrence within a sequence
- **WHEN** a schedule targets the second write of the fourth file in a multi-file sequence
- **THEN** the first three files complete, the fourth fails on its second write, and the remainder of the sequence is unaffected except as the caller decides

### Requirement: List latency and hang faults for deadline tests
`quickthorn-testkit` / FakeVfs SHALL support injecting delay or hang behavior on
directory `list` (or stream production) so listing-deadline tests can advance an
injected clock and observe the slow and stalled phases without real network
mounts.

The same latency fault SHALL be reachable from the desktop binary when it is
built with the `e2e-testing` feature, scoped to a caller-supplied path, so the
product loop can drive a genuinely stalled listing through the real application
entry points. It MUST NOT be reachable in a release build.

#### Scenario: Delayed list trips slow then stalled under TestClock
- **WHEN** FakeVfs is configured to delay `list` beyond the session indicator and stall thresholds and the test clock advances past those thresholds
- **THEN** the listing session reports slow then stalled, remains incomplete, and records no listing error, as specified by listing-deadlines

#### Scenario: Delayed list yields its rows once the delay elapses
- **WHEN** a delayed `list` finally produces entries after the stall threshold has passed
- **THEN** those entries land in the session and the session completes normally

#### Scenario: Latency fault is absent from a release build
- **WHEN** the desktop binary is built without the `e2e-testing` feature
- **THEN** no configuration can install a list-latency fault

