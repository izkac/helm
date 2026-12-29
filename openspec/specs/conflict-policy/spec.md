# conflict-policy Specification

## Purpose
TBD - created by archiving change phase-3a-ii-operation-engine. Update Purpose after archive.

## Requirements

### Requirement: A job never silently overwrites
An operation SHALL NOT replace or truncate an existing destination unless the job's conflict policy explicitly permits it or a caller has explicitly resolved that collision. There SHALL be no path through the engine that writes over existing data without one of those two authorisations.

`ARCHITECTURE.md` §5.4 states this as an absolute, and it is the single behaviour that decides whether a file manager is trustworthy. Everything else in this capability exists to make it enforceable rather than aspirational.

#### Scenario: An unauthorised collision does not write
- **WHEN** a job whose policy is to ask meets an existing destination
- **THEN** the destination's content is unchanged and the job has not written to it

#### Scenario: No code path bypasses the check
- **WHEN** the conformance and fault suites run every operation kind against existing destinations
- **THEN** every kind either refuses, parks, or acts under an explicit policy, and none writes silently

### Requirement: Pre-scan resolves what can be known up front
A job SHALL scan its sources before executing, producing a plan of items with their destinations and sizes, and SHALL identify the destination collisions visible at scan time.

The scan SHALL NOT be treated as authoritative at write time. A destination absent during the scan may exist when the item runs, so the collision check SHALL be repeated at write time.

A design that resolved conflicts only from the scan would be a time-of-check-to-time-of-use hole with a user's data on the far side of it.

#### Scenario: Collisions are known before work starts
- **WHEN** a copy is submitted whose destination directory already holds two of the source names
- **THEN** the plan identifies both collisions before any byte is written

#### Scenario: A collision appearing after the scan is still caught
- **WHEN** a destination is created by something else between the scan and the item's execution
- **THEN** the collision is detected at write time and handled by the job's policy, not overwritten

### Requirement: Every job carries a conflict policy chosen by its submitter
A job SHALL be submitted with one of: ask, overwrite, overwrite-older, skip, rename, or fail. The engine SHALL NOT supply a default that silently does more or less than the caller asked for.

A non-interactive caller that submits ask without an answering process will park; that state SHALL remain visible rather than being hidden as a hang.

#### Scenario: Each policy behaves as named
- **WHEN** a job meeting an existing destination is run once under overwrite, skip, rename and fail
- **THEN** overwrite replaces the destination, skip leaves it and records the item skipped, rename writes beside it under a new name, and fail records the item failed

#### Scenario: Ask parks rather than guessing
- **WHEN** a job whose policy is ask meets a collision
- **THEN** it enters the awaiting-decision state and remains there until a decision arrives

#### Scenario: Conditional overwrite preserves nonolder destinations
- **WHEN** overwrite-older meets a regular file with the same or a later modification time
- **THEN** it leaves that destination unchanged and records the item skipped

### Requirement: A parked job is resolved by a command, never by a callback
A job awaiting a decision SHALL be resumed by an ordinary command carrying the job identifier and the decision. The engine SHALL NOT hold a caller-supplied closure, channel, or any other process-local reference to obtain a decision.

ADR-0004 keeps a socket between core and frontend possible; a prompt callback is the most natural design here and the one that would silently foreclose it. A parked, journaled job also survives the frontend that parked it — a callback dies with its caller.

#### Scenario: Resolution arrives as data
- **WHEN** a parked job is resolved
- **THEN** the resolution is a plain serialisable command naming the job and the decision, with no process-local reference in it

#### Scenario: A parked job outlives the caller that parked it
- **WHEN** the frontend that submitted a parked job exits and a new one starts against the same queue
- **THEN** the job is still parked and still resolvable

#### Scenario: An answer given before a restart still counts
- **WHEN** a paused job's parked collision is answered for that item only, and Quickthorn restarts before the job continues
- **THEN** the job stays queued until it is resumed, resuming applies the answer to that item without asking again, and the next collision parks as usual

### Requirement: Apply-to-all binds the remainder of the job
A decision MAY be marked apply-to-all, which SHALL apply it to every subsequent
collision in that job without further parking. It SHALL NOT apply to other jobs,
and SHALL NOT apply retroactively to items already resolved. A decision carrying
a caller-supplied name SHALL NOT be markable apply-to-all.

#### Scenario: Later collisions inherit the decision
- **WHEN** a job with three collisions is resolved at the first with skip and apply-to-all
- **THEN** the remaining two are skipped without parking, and the job completes

#### Scenario: Other jobs are unaffected
- **WHEN** one job is resolved with apply-to-all and a second job is running with the ask policy
- **THEN** the second job still parks on its own collisions

#### Scenario: A supplied name is not applied to later collisions
- **WHEN** a collision is resolved with a caller-supplied name
- **THEN** the decision applies to that collision only and a later collision in
  the same job parks again

### Requirement: Rename resolution is deterministic
Resolving a collision by renaming SHALL produce a name derived from the original by a documented, reproducible rule, so that the same inputs always yield the same result.

A scripted run that produces different names on different days is not reproducible, and a user cannot predict where their file went.

#### Scenario: The same collision yields the same name
- **WHEN** the same file is copied twice into a directory already holding that name, under the rename policy
- **THEN** the first produces the documented first alternative name and the second produces the documented second, deterministically

#### Scenario: Rename does not disturb the existing entry
- **WHEN** a collision is resolved by rename
- **THEN** the pre-existing destination retains its original content and name

### Requirement: A GUI may consume Ask through query and command
A GUI submitting a job with the ask policy SHALL consume a collision by observing `AwaitingDecision`, querying the recorded conflict, and dispatching `ResolveConflict`. The engine MUST NOT invoke a GUI prompt callback or depend on the conflict card remaining open.

The GUI MAY automatically present a conflict and MAY allow that presentation to be dismissed. Dismissal MUST leave the job parked and resolvable because the durable job state, not the visible card, is authoritative.

The same query and command surface SHALL carry failures parked under the ask
error policy, and the queried data SHALL be sufficient to present the failure's
reason and the decisions actually available for that item.

#### Scenario: A queried conflict drives the card
- **WHEN** a GUI observes that a job is awaiting a decision and queries that job
- **THEN** the returned conflict data is sufficient to present the colliding names and supported resolutions

#### Scenario: A card decision resumes through the command surface
- **WHEN** the user chooses a conflict decision in the GUI
- **THEN** the GUI dispatches `ResolveConflict` with the job id, decision, and apply-to-all value

#### Scenario: Closing the GUI does not lose the conflict
- **WHEN** a conflict card is dismissed or the frontend exits without deciding
- **THEN** the job remains parked and a later query returns the same unresolved conflict

#### Scenario: A parked failure is queryable the same way
- **WHEN** a GUI observes a job awaiting a decision because an item failed
- **THEN** the returned data identifies the failing item, its reason, and which
  of retry, skip, skip-all and abort are available for it

### Requirement: The desktop chooses Ask for file jobs
The desktop SHALL submit every copy, move, rename, make-directory, and permanent-delete job with the ask policy. It MUST NOT use an implicit overwrite, skip, rename, or fail default for GUI-submitted work.

#### Scenario: A desktop copy never silently overwrites
- **WHEN** a desktop copy meets an existing destination before the user has chosen a resolution
- **THEN** the destination remains unchanged and the job parks in `AwaitingDecision`

#### Scenario: An apply-to-all choice remains job-scoped
- **WHEN** the desktop resolves one job with Overwrite and apply-to-all
- **THEN** later conflicts in that job inherit Overwrite and a separate desktop job still parks under Ask

### Requirement: A collision may be resolved with a caller-supplied name
A conflict decision MAY carry a caller-chosen destination name, and the engine SHALL use that name instead of the deterministic derived one.
The engine SHALL subject it to the same write-time collision check as any other
destination. A supplied name that is itself occupied at write time SHALL park
again under the job's policy and SHALL NOT overwrite.

A supplied name SHALL NOT be expressible as a [`ConflictPolicy`], only as a
decision. A policy describes what a job does unattended, and a typed name has no
unattended meaning.

A supplied name and apply-to-all SHALL be mutually exclusive, and the decision
type SHALL make the combination unrepresentable rather than rejecting it at
runtime. One typed name cannot answer a second, different collision.

This is the one new path in this change that reaches a write, and
`ARCHITECTURE.md` §5.4 is absolute: a name the user typed earns no exemption
from the check every other destination gets.

#### Scenario: A supplied name is used
- **WHEN** a parked collision is resolved with the supplied name `report-v2.docx`
  and nothing occupies that name
- **THEN** the item is written as `report-v2.docx` and the colliding destination
  is untouched

#### Scenario: A supplied name that also collides parks again
- **WHEN** a parked collision is resolved with a supplied name that is itself
  occupied at write time
- **THEN** the job parks again and neither destination is overwritten

#### Scenario: A supplied name cannot be applied to all
- **WHEN** a caller attempts to combine a supplied name with apply-to-all
- **THEN** the combination is not representable in the decision it dispatches

#### Scenario: A supplied name is not a policy
- **WHEN** a job is submitted unattended
- **THEN** no submitted policy can carry a caller-supplied name

### Requirement: A job may be submitted to ask about failures that are not collisions
A job SHALL be submittable with an error policy of ask. Under that policy an item
failing for a reason that is not a collision SHALL park the job awaiting a
decision, using the same parked state, query and command surface that a collision
uses.

Continue and stop remain available and unchanged. A caller that cannot answer —
a script, a headless run — SHALL keep choosing one of those, and a job submitted
with ask that nobody answers SHALL remain visibly parked rather than hang
silently.

Deciding at submit time what to do about a failure that has not happened yet
forces the caller to guess. A transient network error on a mounted share is the
case that matters: continue silently skips work a retry would have completed,
and stop abandons a transfer for one recoverable fault.

#### Scenario: A failure parks under the ask policy
- **WHEN** an item in a job submitted with the ask error policy fails for a
  reason that is not a collision
- **THEN** the job enters the awaiting-decision state and the failure is
  queryable

#### Scenario: Continue and stop are unchanged
- **WHEN** a job submitted with continue, and a job submitted with stop, each
  meet an item failure
- **THEN** the first records the failure and proceeds, and the second stops the
  job, exactly as before this change

#### Scenario: An unanswered failure stays visible
- **WHEN** a job parked on a failure is never answered
- **THEN** it remains parked and resolvable, and is not reported as complete

### Requirement: A parked failure is answered by retry, skip, skip-all or abort
A job parked on a failure SHALL be resolvable with exactly one of: retry this
item, skip this item, skip every remaining failure in this job, or abort the
job. Skip-all SHALL bind only the remainder of that job, matching the existing
apply-to-all rule for collisions.

Retry SHALL be offered only where retrying the item cannot double-apply a
partially completed effect. Where an operation kind cannot be retried safely
after its particular failure, retry SHALL NOT be offered for that item.

An operation that failed part-way may have left a partial effect — a truncated
destination, or a move whose copy landed but whose source removal did not.
Re-running such an item blindly is how a retry button destroys data, and
`OPERATIONS.md` already forbids offering a control that cannot truthfully do
what it says.

#### Scenario: Retry re-attempts the item
- **WHEN** a job parked on a recoverable failure is resolved with retry and the
  underlying cause has cleared
- **THEN** the item completes and the job continues

#### Scenario: Skip-all binds the rest of the job only
- **WHEN** a job parked on a failure is resolved with skip-all
- **THEN** the job's remaining failures are recorded without parking, and a
  second job submitted with the ask policy still parks on its own failures

#### Scenario: Abort stops the job
- **WHEN** a job parked on a failure is resolved with abort
- **THEN** the job stops, its completed items remain, and its outcome counts
  report what actually happened

#### Scenario: Retry is withheld where it is unsafe
- **WHEN** an item fails in a way that leaves a partial effect that re-running
  would double-apply
- **THEN** retry is not among the decisions offered for that item

#### Scenario: Retrying does not double-apply
- **WHEN** an item that left a partial effect is retried under a kind where
  retry is offered
- **THEN** the completed work is not applied twice and the destination reflects
  exactly one application

### Requirement: Conditional overwrite replaces only older regular files
Quickthorn SHALL support OverwriteOlder as a serializable conflict decision and submit-time policy. For copy/move regular-file collisions with known timestamps, it SHALL replace a destination only when its freshly read modification time is strictly earlier than the source's. Equal/newer destinations SHALL be skipped. Missing timestamps, unavailable metadata or unsupported entry types SHALL never authorize replacement. Availability SHALL explain when this answer cannot be offered for the displayed question. Apply-to-all SHALL reevaluate every subsequent collision and remain scoped to the job, including after journal recovery.

#### Scenario: Mixed timestamps under one decision
- **WHEN** OverwriteOlder applies to destinations older than, equal to, and newer than their source files
- **THEN** only the older destination is replaced and the equal/newer entries remain byte-identical and are counted skipped

#### Scenario: Unknown facts and changed facts fail closed
- **WHEN** timestamp or regular-file evidence is unavailable, or an older destination becomes newer before execution
- **THEN** unknown evidence cannot authorize replacement and a newly newer destination is preserved

#### Scenario: Every frontend reaches the same behavior
- **WHEN** CLI, TUI or desktop chooses OverwriteOlder for a parked job
- **THEN** the shared decision reaches the engine and no frontend compares timestamps or performs the write itself

### Requirement: Link jobs never replace an occupant
A create-link job SHALL accept only the ask, skip, rename and fail policies. A create-link job submitted with overwrite or overwrite-older SHALL be refused with a typed invalid-policy error before it is queued. When a link job parks on ask, the decisions offered SHALL exclude overwrite. Rename and supplied-name resolution SHALL behave as for other jobs. Because link creation fails natively on an occupied path, a collision appearing after the scan SHALL be detected at creation time and handled by the job's policy. It SHALL never be replaced.

#### Scenario: Overwrite policy is refused for links
- **WHEN** a create-link job is submitted with the overwrite policy
- **THEN** submission returns a typed invalid-policy error and no job is queued

#### Scenario: Parked link collision offers no overwrite
- **WHEN** a create-link job under ask meets an existing entry at a link path
- **THEN** the job parks, the available decisions are skip, rename, rename with a supplied name and abort, and the existing entry is unchanged

#### Scenario: Rename places the link beside the occupant
- **WHEN** a create-link job under rename meets an existing `notes.txt` in the link folder
- **THEN** the link is created under the deterministic renamed name and `notes.txt` is unchanged
