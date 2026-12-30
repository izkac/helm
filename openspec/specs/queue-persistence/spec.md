# queue-persistence Specification

## Purpose
TBD - created by archiving change phase-3a-ii-operation-engine. Update Purpose after archive.

## Requirements

### Requirement: The queue is journaled and survives the process that created it
Job submission, plan, per-item progress, conflict state and terminal outcome SHALL be recorded to a durable journal. A new engine opened against an existing journal SHALL reconstruct the queue as it stood.

Opening an existing journal in the desktop MUST NOT automatically resume an interrupted job or resolve a parked conflict. Recovered jobs SHALL remain visible and idle until an explicit `ResumeRecovered` command, and parked jobs SHALL remain awaiting their recorded decision.

`ARCHITECTURE.md` §5.4 requires that jobs survive frontend restarts. A queue held only in memory turns every crash during a long copy into an unanswerable question about what was actually written. Automatic resume would preserve the queue but violate user control by restarting filesystem writes merely because the application opened.

#### Scenario: A queue reopens with its jobs
- **WHEN** an engine with queued, running and completed jobs is dropped and a new engine opens the same journal
- **THEN** the jobs are present with their states and recorded failures, unfinished jobs with their plans, and completed jobs as the compaction requirement below allows

#### Scenario: A parked job is still parked after a restart
- **WHEN** a job awaiting a conflict decision is interrupted by a restart
- **THEN** the reopened queue reports it awaiting the same decision, and resolving it proceeds correctly

#### Scenario: An interrupted job does not auto-resume
- **WHEN** the desktop opens a journal containing a job interrupted while running
- **THEN** the job is reconstructed as recovered and no item executes until `ResumeRecovered` explicitly names it

#### Scenario: Explicit recovery resumes from the durable checkpoint
- **WHEN** the user dispatches `ResumeRecovered` for an interrupted job
- **THEN** execution restarts after its last completed item, with the interrupted item redone from its start

#### Scenario: A kill while a plan is being written
- **WHEN** the process is killed after a job's submission is recorded but before its complete plan is, and the queue is reopened and resumed
- **THEN** the job is planned again before it runs, an undo or redo is submitted again from its receipt, and no job completes having run only part of a plan

#### Scenario: A kill before the first record
- **WHEN** the process is killed after creating the journal file but before writing anything to it
- **THEN** the empty file opens as a new queue

### Requirement: The checkpoint is the item boundary
A checkpoint SHALL be recorded when an item completes, and the journal SHALL NOT claim durable progress within an item. Checkpoints are identified by item index: when several items of one job are in flight they MAY complete in any order, and resume SHALL start at the lowest-indexed item not recorded as complete and SHALL NOT execute again any item recorded as complete, whatever its index.

This follows from the write contract rather than being a free choice: publication is atomic per item (ADR-0012), so "item N is complete" is a fact the provider already guarantees, while a failed chunk is terminal for publication (ADR-0013), so there is no partial file any finer checkpoint could resume into. Recording a byte offset would record a position nothing can seek back to.

#### Scenario: Completed items are not redone
- **WHEN** a job is killed after four of ten items and the queue is reopened
- **THEN** resuming starts at the fifth item and does not rewrite the first four

#### Scenario: The interrupted item is redone in full
- **WHEN** a job is killed partway through writing an item and the queue is reopened
- **THEN** that item is executed again from its start, and the specification states this rather than implying resumption

#### Scenario: Items completed out of order are not redone
- **WHEN** items 5 and 7 of a job are recorded complete but item 6 is not, and the queue is reopened and resumed
- **THEN** resuming executes item 6 and then continues from item 8, and neither item 5 nor item 7 is written again

#### Scenario: An item published before the kill but not yet recorded complete is not redone
- **WHEN** an item's destination was published but the kill came before its completion was recorded, and the queue is reopened and resumed
- **THEN** resume finds the destination holding the source's content, records the item complete without writing it again, and neither applies the conflict policy to it nor reports it as skipped
- **AND** the recognised item's undo is recorded as unavailable, with a reason naming the file, so undo of that job is refused and removes nothing

### Requirement: A torn journal tail is discarded, not parsed
The journal SHALL be append-only and record-per-line, and recovery SHALL read records until one fails to parse, discarding that record and everything after it.

A crash can only ever truncate the final record of an append-only log. A format that re-serialises a whole document could be truncated into something that still parses and is wrong, which is the failure mode worth designing out rather than detecting.

#### Scenario: A truncated final record is dropped
- **WHEN** a journal whose last line has been cut mid-record is opened
- **THEN** every complete record before it is recovered, the partial record is ignored, and no error is raised

#### Scenario: Recovery is not confused by trailing bytes
- **WHEN** a journal ends with arbitrary bytes that are not a valid record
- **THEN** recovery yields the same queue as the same journal without them

### Requirement: A killed process leaves no orphan staging artefact
Before creating a write handle for an item, the engine SHALL journal the item's destination together with the staging tag it will pass to the provider, and SHALL make that record durable. The records of several items MAY be made durable together, by one durable write, provided that write completes before a write handle exists for any of those items. On recovery, the engine SHALL ask the provider to discard any incomplete write for each destination recorded as in flight, however many there are.

This is the case a `SIGKILL` produces and nothing else can see: the provider hides its staging names from its own listing (ADR-0014), so an orphan is invisible to the engine, while the provider cannot distinguish a dead process's leftovers from a live process's work in progress. Journaling the tag first is what closes the window — a tag read back from the handle could only be recorded after the handle, and therefore the staging file, already existed.

#### Scenario: A hard kill mid-write leaves nothing behind after recovery
- **WHEN** the process is killed without unwinding while an item is mid-write, and the queue is then reopened
- **THEN** recovery removes the staging artefact for that item, and the destination's parent directory contains no leftover entry under any name

#### Scenario: Another process's in-flight write is not disturbed
- **WHEN** recovery runs while a second writer holds an unrelated in-flight write in the same directory
- **THEN** only artefacts matching the recorded tags are discarded and the second writer's work is untouched

#### Scenario: One durable write covers a batch of items
- **WHEN** a job starts a batch of items whose staging records are made durable together, and the process is killed while several of them are mid-write
- **THEN** recovery removes the staging artefact of every item of the batch that had not completed, and of none that had

### Requirement: Restart resumes or rolls back, and never presents a partial file as complete
After any interruption, every destination the queue touched SHALL be either the complete intended content or absent. No destination SHALL hold partial content under its final name.

#### Scenario: Every checkpoint survives a kill
- **WHEN** a job is killed at each of its checkpoints in turn and the queue is reopened after each
- **THEN** in every case each destination is either complete and correct or absent, and the job resumes to a correct final state

#### Scenario: A rolled-back job leaves the source untouched
- **WHEN** a move is interrupted and rolls back
- **THEN** the source entry remains present and unmodified

### Requirement: A journal write failure is fatal to the job it describes
If a checkpoint cannot be made durable, the engine SHALL stop the affected job and report the failure rather than continue executing un-journaled work.

An item executed without a durable record is an item recovery cannot clean up, which converts a full disk into exactly the orphan this capability exists to prevent.

#### Scenario: Journaling under a full disk stops the job
- **WHEN** the journal's storage refuses a write during a running job
- **THEN** the job stops with a reported failure and does not begin further items

#### Scenario: The queue remains recoverable
- **WHEN** a queue whose journal failed mid-job is reopened
- **THEN** it recovers to the last durable checkpoint with the data-safety invariants intact

### Requirement: Undo state and artifacts survive restart
The durable queue journal SHALL reconstruct the global undo descriptor,
receipt effects, spent state, and every still-owned backup tag. A journal from
before global undo existed SHALL recover normally with an empty undo slot;
completed legacy jobs MUST NOT be guessed into receipts.

#### Scenario: Ready undo survives restart
- **WHEN** a reversible job completes, the process exits, and the same queue reopens
- **THEN** the same operation and source job are reported ready for undo

#### Scenario: Legacy journal has no invented undo
- **WHEN** a current engine opens a valid older journal containing completed jobs but no undo records
- **THEN** those jobs recover and global undo reports an empty slot

### Requirement: Backup cleanup is exact and journaled
Replacing or spending the single slot SHALL schedule cleanup of obsolete
journal-owned backup artifacts by exact recorded tag. Recovery MUST retry
recorded incomplete cleanup and MUST NOT glob for or delete lookalike user
paths.

#### Scenario: New slot cleans the old backup
- **WHEN** a newer completed action replaces a slot that owns an overwrite backup
- **THEN** the old backup is deleted through recorded cleanup and no longer counts as recoverable state

#### Scenario: Cleanup failure remains visible
- **WHEN** a provider refuses backup cleanup
- **THEN** recovery retains the exact cleanup record and reports the storage error without deleting unrelated entries

### Requirement: Deferred preparation requires a journal format transition
The journal SHALL distinguish accepted requests awaiting preparation from completed plans through a format understood by its reader. A current reader SHALL retain recovery support for valid older journals and durably record the new format before writing deferred-preparation records. Discarded torn-tail bytes SHALL be removed before appending, and a valid final record without a newline SHALL be separated from new records. Readers that do not understand this format MUST refuse it rather than treating a pending or partial plan as runnable work.

#### Scenario: Existing journal is upgraded before deferred submission
- **WHEN** a current engine opens a valid older journal and accepts an import with deferred preparation
- **THEN** the journal contains a durable format transition before the new pending request, and existing job recovery is preserved

#### Scenario: Older reader encounters deferred-capable journal
- **WHEN** an older Quickthorn build opens the newer journal format
- **THEN** it refuses the unsupported version instead of resuming an empty or partial plan

#### Scenario: Torn older tail cannot hide the transition
- **WHEN** an older journal with a torn final record is upgraded and accepts a deferred request
- **THEN** reopening observes the format transition and accepted request rather than discarding them behind the old malformed tail

### Requirement: Batched in-flight records remain readable
The journal SHALL represent a batch of in-flight items and out-of-order completions in a format its reader understands, and a current reader SHALL recover older journals — which record one in-flight item at a time — exactly as before.

#### Scenario: An older journal recovers unchanged
- **WHEN** a journal written before batched in-flight records existed is reopened by the current reader
- **THEN** the queue, cursor, in-flight destinations and undo state are reconstructed as the older reader would have reconstructed them

#### Scenario: A batch record round-trips through recovery
- **WHEN** a journal holding a batch in-flight record and some of that batch's completions is reopened
- **THEN** the reconstructed job lists exactly the incomplete items of the batch as in flight and the completed ones as done

### Requirement: The journal is compacted so it stays bounded
The journal SHALL be rewritten without the records finished jobs no longer need when it is opened at or above 32 MiB, when it holds more finished jobs than the history retention policy's job limit, when the policy has an age limit and any unpinned finished job is older than it, when live history-dismissal records are present, when the retention policy is changed while the journal is open, or after a job finishes once it has grown past 32 MiB and doubled since its last compaction. The retention policy SHALL consist of a job limit and an optional age limit in days, supplied by the host when the journal is opened and when the user changes it; a host that supplies none SHALL get 1,000 jobs and 90 days. A compacted journal SHALL replay every unfinished job, every job a pending overwrite backup depends on, the undo slot and pending backups exactly as the uncompacted journal would. Dismissed jobs and unpinned finished jobs older than the age limit SHALL be dropped. Among remaining finished jobs, the newest jobs up to the job limit SHALL be kept as summaries carrying their request's kind, first path, destination and path count, state, totals, counters, finish time, durable issue acknowledgement, retry links and recorded failed items, with no plan and no other per-file detail; older finished jobs SHALL be dropped. Records a later `Submitted` for the same job supersedes SHALL be dropped. Compaction SHALL write and sync a complete copy beside the journal and replace the journal by rename, SHALL be skipped while an undo is being submitted, and a failure to compact SHALL leave the journal as it was. A compacted journal declares format 5 unless it carries newer-format records (such as format 10 history lifecycle records or failed-item records), in which case it declares the newest such format so older readers refuse it.

An append-only journal that keeps every finished job grows without bound: one 135,311-file move journals every path three times, and a journal reached 761 MB on a nearly full system disk before a write to it failed. Replaying it also cost every startup the time to parse all of it.

#### Scenario: Finished jobs shrink to summaries
- **WHEN** a journal holding more finished jobs than the job limit is compacted and reopened
- **THEN** the newest jobs up to the limit read with the same state, route, totals, counters and failed items as before, other per-file rows are reported unavailable rather than invented, older ones are absent, and new job ids continue past every id the journal held

#### Scenario: Unfinished work is untouched
- **WHEN** a journal holding a parked or interrupted job and a ready undo slot is compacted and reopened
- **THEN** that job, its plan and checkpoints, and the undo slot are reconstructed exactly as without compaction, and the undo still reverses what its job did

#### Scenario: An interrupted compaction changes nothing
- **WHEN** the process dies after writing part of the compacted copy
- **THEN** the next open recovers the original journal and discards the partial copy

#### Scenario: The age limit can be switched off
- **WHEN** the retention policy has no age limit and the journal holds finished jobs a year old, fewer than the job limit
- **THEN** opening the journal keeps all of them

#### Scenario: Lowering the job limit applies at once
- **WHEN** the job limit is lowered from 1,000 to 10 while 40 finished jobs are in History
- **THEN** History holds the newest 10 immediately and after reopen, and active work and the undo slot are unchanged

### Requirement: Prepared admission preserves durable acceptance
Request encoding MAY be prepared before confirmation without queuing a job, changing the durable queue or mutating source/destination storage. Accepting that prepared request SHALL durably record its exact intent before returning a job id. The worker SHALL scan and durably commit its complete plan before any item mutates storage. A prepared request SHALL belong to its originating engine and be consumable at most once. Existing journals and native path fidelity SHALL remain readable without lossy conversion.

#### Scenario: Preview is abandoned
- **WHEN** a prepared transfer is cancelled without confirmation
- **THEN** no job or durable queue record is created and storage is untouched

#### Scenario: Accepted intent survives before preparation finishes
- **WHEN** a process stops after prepared admission returns but before its worker commits the plan
- **THEN** recovery retains the exact accepted request, waits for explicit resume and can prepare it again

#### Scenario: Journal write fails during acceptance
- **WHEN** durable recording of a prepared request fails
- **THEN** acceptance returns an error and no job executes

### Requirement: Shared-parent intents have an explicit compact format
A captured directory transfer SHALL persist one source parent, exact native child names, operation and destination rather than a full path object per child. The writer SHALL durably declare format 7 before that request, lazily in the same acceptance write. Existing format-1 through format-6 journals and ordinary request shapes SHALL remain readable. A compact request without its declaration or with malformed/empty/path-component child names SHALL be refused. Compaction SHALL retain live compact intents and exact native names; retired history SHALL keep its original source count while trimming names.

#### Scenario: Older readers encounter the new intent
- **WHEN** a format-6-or-earlier reader encounters a compact-intent journal
- **THEN** it refuses the format-7 boundary instead of silently dropping the accepted request

#### Scenario: Compact intent survives compaction
- **WHEN** compaction overlaps acceptance of a compact intent
- **THEN** replay retains its version declaration and exact request; retired history retains the full source count

### Requirement: Non-mutating skip checkpoints can be batched durably
The journal SHALL preserve individual skipped item identities while allowing bounded groups to share a durable write. Settled batch progress SHALL NOT be published before its checkpoint succeeds. Existing starting-before-mutation and publication/recovery guarantees SHALL remain intact. Recoverable skipped-byte facts SHALL derive from retained plans and outcomes; unavailable retired legacy facts SHALL remain unknown.

#### Scenario: Restart after a committed skip batch
- **WHEN** the engine restarts after a skip batch checkpoint
- **THEN** those exact items remain skipped and known skipped-byte work is reconstructed without executing them

#### Scenario: A checkpoint fails
- **WHEN** writing or syncing a skip batch fails
- **THEN** execution stops with a journal error instead of reporting the uncommitted batch as complete

#### Scenario: A torn non-mutating tail
- **WHEN** a crash interrupts a batch record tail
- **THEN** complete preceding item records replay and any unrecorded skip is safely rechecked without fabricating a mutation

### Requirement: Transfer options are journaled with the job
The journal SHALL record a job's transfer options (filter, verify, speed limit) with its accepted request. It SHALL record each later per-job speed-limit change, and the last recorded value wins on recovery. It SHALL record the filter outcome counts with the plan. These records SHALL use the journal's format-transition mechanism: a current reader SHALL recover older journals with default options, and readers that do not understand the new format MUST refuse it rather than resume filtered, verified or limited work without those guarantees. Recovery SHALL resume the journaled plan without rescanning. A recovered import whose preparation had not completed SHALL apply its recorded filter when it is prepared.

#### Scenario: A recovered job keeps its options
- **WHEN** a verified copy limited to 1 MiB/s, whose limit was later changed to 2 MiB/s, is interrupted and reopened
- **THEN** the recovered job reports `verify = true` and a 2 MiB/s limit, and after `ResumeRecovered` its remaining items are verified and limited

#### Scenario: Older journal recovers with defaults
- **WHEN** a journal written before transfer options existed is reopened by the current reader
- **THEN** its jobs recover exactly as before, with no filter, no verification and no per-job limit

#### Scenario: Older reader refuses the new format
- **WHEN** an older Quickthorn build opens a journal holding transfer options
- **THEN** it refuses the unsupported format instead of running the work without them

### Requirement: Interrupted verification leaves nothing published
A process killed while an item is being written or read back for verification SHALL leave that item's destination exactly as before the item. Recovery SHALL discard its staging artefact by the recorded tag and redo the item in full, including verification. An item found published before the kill but not recorded complete SHALL be recognised as verified, because publication of a verified item happens only after a matching check.

#### Scenario: Kill during read-back
- **WHEN** the process is killed while a verified item is being read back, and the queue is reopened and resumed
- **THEN** no staging artefact remains, the destination was absent or unchanged until the redo, and the redone item is verified before publication

### Requirement: Failed items of finished jobs are journaled
When a job reaches a terminal state with one or more failed items, the journal SHALL durably record, before the terminal state is reported, those items' source path, target path and failure reason, at most 1,000 per job, together with the job's total failure count. The record SHALL use a new journal format version declared before its first use; a reader that does not understand it MUST refuse the journal. Jobs recovered on open SHALL report their recorded failures through the same job-error queries as before the restart. A job read from an older journal with failures but no failed-item record SHALL report its failures as unavailable rather than as an empty list.

#### Scenario: Failures survive a restart
- **WHEN** a copy finishes with three failed files and the queue is reopened
- **THEN** the job reports the same three failed files with their reasons

#### Scenario: Failures survive compaction
- **WHEN** a journal holding that job is compacted and reopened
- **THEN** the job still reports the same three failed files with their reasons

#### Scenario: Large failure lists are capped honestly
- **WHEN** a delete finishes with 5,000 failed files
- **THEN** 1,000 failed items are recorded, and the job reports 5,000 failures of which 1,000 are listed

#### Scenario: Older journals do not invent an empty list
- **WHEN** a journal written before this change holds a job that finished with failures
- **THEN** the job opens normally and reports its failure details as unavailable

#### Scenario: Older builds refuse the new format
- **WHEN** a Quickthorn build that predates this change opens a journal containing failed-item records
- **THEN** it refuses the unsupported version

### Requirement: Finished jobs persist execution summaries and per-job file outcomes
When a job reaches a terminal state, the journal SHALL record its frozen elapsed duration and, when known, its settled file split (`files_succeeded`, `files_skipped`, `files_failed`) on `Terminal` and `Retired` records under journal format 13 (declared lazily; older builds refuse it, and older journals without these fields recover `Unavailable` / `split_known = false`). Retained settled per-file outcome rows (up to 1,024 per job) SHALL be written atomically to a per-job sidecar file beside the journal (`<journal_path>.outcomes/<job_id>.jsonl`), capped at 50 MiB total across the directory (oldest jobs pruned first), streamed on demand when queried, and deleted when the job is dismissed, cleared, or dropped by history retention or compaction.

#### Scenario: Finished delete keeps elapsed time, split, and file list across restarts and compaction
- **WHEN** a delete of 5 files completes, the queue is reopened, and then compacted and reopened again
- **THEN** `TransferDetail` reports the frozen elapsed duration and `files_succeeded = 5` with `split_known = true`, and `FileOutcomeWindow` returns all 5 settled rows on demand

#### Scenario: History cleanup deletes outcome sidecar files
- **WHEN** a finished job is dismissed, cleared, or pruned by retention
- **THEN** its `<job_id>.jsonl` sidecar file is removed from disk

### Requirement: Elevation evidence and elevated attempts are journaled through a format transition
The journal SHALL record item-failure elevation evidence, elevated-retry requests (manifest, digest, nonce, origin link) and each elevated item outcome as it arrives, using a format understood by its reader. A current reader SHALL durably record the format transition before writing these records and SHALL keep recovering valid older journals; failures read from older journals SHALL report `EvidenceUnavailable` rather than eligibility guessed from text. Readers that do not understand the format MUST refuse it. A recorded manifest SHALL be bounded to 1 MiB.

#### Scenario: Older journal failures are not eligible
- **WHEN** a journal written before this change is reopened and its access-denied failures are queried
- **THEN** each reports `Ineligible` with reason `EvidenceUnavailable` and the job otherwise recovers unchanged

#### Scenario: Older reader refuses the new format
- **WHEN** an older Quickthorn build opens a journal containing elevated-retry records
- **THEN** it refuses the unsupported version

### Requirement: An interrupted elevated attempt is never relaunched automatically
When Quickthorn restarts after exiting during an elevated job, recovery SHALL keep every item outcome already journaled, SHALL mark the remaining actions `Unknown`, SHALL end the job without starting the helper again, and SHALL NOT resume it through `queue recover --resume` or `ResumeRecovered`. A new elevated retry SHALL require a new explicit request with freshly taken fingerprints.

#### Scenario: Crash during an elevated job
- **WHEN** Quickthorn is killed after the helper reported the first of three actions as `Done`
- **THEN** after restart the job reports one `Done` and two `Unknown` actions, no helper is launched, and resuming recovered work does not restart it

#### Scenario: A new request does not repeat completed work
- **WHEN** after that restart the user requests a new elevated retry including the completed action
- **THEN** the completed action is refused as `Changed` or no longer eligible, and is not performed twice
