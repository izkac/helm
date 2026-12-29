# transfer-rate-limit Specification

## Purpose
Limits how fast transfers move bytes, per job and across all running transfers. Limits can change while jobs run, and behave deterministically under the engine's injectable clock.

## Requirements

### Requirement: Transfers can be limited per job and globally
The engine SHALL support an optional per-job speed limit, set at submission through `TransferOptions.speed_limit` or later by command, and an optional global limit shared by every running transfer. A limit SHALL be either off or a whole number of bytes per second from 65,536 to 107,374,182,400 inclusive. Out-of-range values SHALL be refused with a typed error stating the allowed range. When both limits apply, a job SHALL be held to the lower of its own limit and its share of the global budget. Parallel items within one job SHALL share that job's limit.

#### Scenario: Global limit is shared
- **WHEN** two jobs run under a global limit of 1 MiB/s and no per-job limits, and the stepped clock advances 10 s
- **THEN** the bytes the two jobs transferred together are at most 10 MiB plus one burst

#### Scenario: The lower limit wins
- **WHEN** a job limited to 512 KiB/s runs under a global limit of 4 MiB/s
- **THEN** its transferred bytes over 10 stepped seconds are at most 5 MiB plus one burst

#### Scenario: Out-of-range limit refused
- **WHEN** a limit of 1,000 bytes per second is requested
- **THEN** it is refused with a typed error naming the 64 KiB/s minimum and nothing changes

### Requirement: Limits are token buckets on the engine clock
Each limit SHALL be a token bucket refilled from the engine's injectable monotonic clock, with a burst of the larger of 250 ms of the rate and 64 KiB. A transfer SHALL acquire tokens for every chunk it reads or writes in the generic copy loop, including verification read-back. The balance MAY go negative, so a chunk larger than the burst proceeds and later chunks wait until the debt is repaid. Folder creation, rename, delete and other operations that move no file bytes SHALL NOT be limited. With a stepped clock, the bucket's grants and waits SHALL be exactly reproducible.

#### Scenario: Long-run rate is exact under the stepped clock
- **WHEN** a 16 MiB copy runs under a 1 MiB/s limit with a stepped clock that advances only when the engine waits
- **THEN** the job completes after at least 15.75 stepped seconds, and the same run repeated produces the same sequence of waits

#### Scenario: Unlimited jobs do not wait
- **WHEN** a copy runs with no per-job or global limit
- **THEN** the bucket records no waits, and the item may use the provider fast path as before

### Requirement: Limits are adjustable while a job runs
A per-job limit SHALL be changeable, including to off, on a queued, running, paused or parked job through a typed command, and SHALL take effect within one chunk. A change to the global limit SHALL take effect for every running transfer within one chunk. A transfer waiting on a bucket SHALL be woken by a limit change, a pause or a cancel, and SHALL honour pause and cancel within the existing bounded delay. A per-job change on a terminal job SHALL be refused with a typed reason.

#### Scenario: Raising the limit speeds up a running job
- **WHEN** a job waiting on a 64 KiB/s limit has its limit set to off
- **THEN** the waiting chunk proceeds without waiting for its previous deadline, and no later chunk waits

#### Scenario: Cancel during a throttle wait
- **WHEN** a job is waiting on its bucket and is cancelled
- **THEN** it stops within one chunk, and the cancellation guarantees (no orphan, completed items kept) hold

### Requirement: Fast-path items obey limits at segment granularity
An item SHALL use the generic copy loop when any limit applies to it at the time it starts. If a limit is applied while an item is already on the provider fast path, that item SHALL account each completed segment against the bucket as debt and wait before its next segment. The average rate SHALL be honoured with a burst of at most one segment.

#### Scenario: A limit set mid fast copy is honoured on average
- **WHEN** a 256 MiB item is on the fast path and a 32 MiB/s job limit is set after its first segment
- **THEN** the item's remaining segments wait so that its average rate from the change onwards does not exceed 32 MiB/s plus one segment of burst

### Requirement: Observation reports limits truthfully
Job observation SHALL report the effective per-job and global limits and whether the job is currently waiting on a limit. Measured rate and estimated time SHALL continue to measure actual transfer work, so a limited job reports its limited rate. Time spent waiting on a limit SHALL count as transfer time, not as a pause.

#### Scenario: Throttled job shows its limit and rate
- **WHEN** a job limited to 1 MiB/s has run long enough for rate samples
- **THEN** its observation reports the 1 MiB/s limit, a measured rate not above 1 MiB/s plus the burst allowance, and an ETA based on that rate

### Requirement: Speed limits are drivable from quickthorn-cli
`quickthorn-cli copy` and `quickthorn-cli move` SHALL accept `--speed-limit <RATE>`, where RATE is bytes per second with an optional `K`, `M` or `G` (1024-based) suffix, or `off`. A running job's limit SHALL be changed through the owning `quickthorn-cli workspace` session's typed command input (`SetJobSpeedLimit`), the same way other live job control works. `quickthorn-cli jobs speed-limit <JOB> <RATE|off> --queue DIR [--json]` SHALL change the limit of a job in a queue whose owning process has exited, and the recovered job SHALL resume with that limit. The global limit SHALL be set through `quickthorn-cli settings set transfer.speed_limit`. JSON output SHALL report limits in bytes per second.

#### Scenario: CLI changes a running job's limit
- **WHEN** a copy submitted with a 64 KiB/s limit is running in a `quickthorn-cli workspace` session and that session's script sends `SetJobSpeedLimit` with the limit off
- **THEN** the command succeeds and a following TransferDetail observation reports off, and the job completes without further throttle waits

#### Scenario: CLI changes a stopped queue's job limit
- **WHEN** a limited copy's process has exited before the job finished and `quickthorn-cli jobs speed-limit <JOB> off --queue Q --json` runs
- **THEN** the JSON reply reports the job's limit as off, and the job resumes unlimited when the queue is recovered

#### Scenario: CLI throttle has a lower time bound
- **WHEN** `quickthorn-cli copy --wait --speed-limit 1M` copies a 4 MiB fixture with the real clock
- **THEN** the copy takes at least 3 seconds; the test asserts only this lower bound, which a loaded runner cannot break
