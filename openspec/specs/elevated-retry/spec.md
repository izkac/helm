# elevated-retry Specification

## Purpose
Lets a user explicitly retry eligible access-denied local item failures with administrator rights through the operating system's consent prompt and a one-shot, digest-bound helper process, while Quickthorn itself stays unprivileged.

## Requirements

### Requirement: Elevation eligibility is typed and derived from durable evidence
Every recorded or parked item failure SHALL report an elevation eligibility: `Eligible`, or `Ineligible` with exactly one typed reason from a closed set (`NotAccessDenied`, `NotLocal`, `UnsupportedOperation`, `PartialEffectPossible`, `LinkOnPath`, `MultipleHardLinks`, `PlatformUnsupported`, `HelperNotProtected`, `HelperMissing`, `AlreadyElevated`, `NoInteractiveSession`, `DisabledBySetting`, `EvidenceUnavailable`). An item SHALL be eligible only when its error is the typed access-denied kind from the local provider on a local-volume path, its operation and stage are one of create folder, copy a regular file, rename or same-volume move, remove a file, remove an empty folder, set attributes, or remove the source of a Move whose copy is proven landed, its retry proof shows no partial effect for that stage, its exact action can be reconstructed from the journal, the setting allows elevation, and the platform reports elevation available. Eligibility SHALL be evaluated only when job failures or parked decisions are queried through bounded windows and SHALL NOT add work to the listing path.

#### Scenario: Access denied on a local copy is eligible
- **WHEN** a copy of a regular file into a local folder fails with the typed access-denied error and the attempt's retry proof shows nothing was written
- **THEN** the failure reports `Eligible`

#### Scenario: A remote failure is not eligible
- **WHEN** a copy into an SFTP destination fails with access denied
- **THEN** the failure reports `Ineligible` with reason `NotLocal` and no elevated control is offered for it

#### Scenario: Other errors are not eligible
- **WHEN** a copy fails because the destination volume is full
- **THEN** the failure reports `Ineligible` with reason `NotAccessDenied`

#### Scenario: Scan failures are not eligible
- **WHEN** a recursive attribute change cannot list a subfolder because access is denied
- **THEN** that scan failure reports `Ineligible` with reason `UnsupportedOperation`

### Requirement: Elevated retry is explicit and previewed before any consent prompt
Quickthorn SHALL never request elevation automatically. A retry with administrator rights SHALL start only from an explicit request naming one job: either its current parked failure, or a selection of its eligible recorded failures. Before requesting OS consent, Quickthorn SHALL build a manifest of the exact actions (paths, operation, conflict choice, identity fingerprints) and SHALL make it reviewable: frontends show a confirmation listing the actions through a window of at most 128 rows with the total, and a dry run returns the manifest and its digest without launching anything. An apply that carries an expected digest SHALL be refused when the rebuilt review record has a different digest.

The review digest returned by dry run and supplied as `--expect-digest` is BLAKE3 over one canonical review record. It contains the origin job ID, requesting user and ordered actions with their kinds, absolute paths, exact attribute values, conflict choices and full fingerprints for every source, destination parent and overwrite target (volume, file ID, kind, size, modification time and link count). It excludes the protocol version, elevated job ID, creation time, nonce and deadline. Apply SHALL rebuild that record and compare the review digest before any consent prompt. A mismatch stops the request. The launch manifest SHALL embed that same record unchanged, without another fingerprint pass, and add version, elevated job ID, creation time, fresh nonce and deadline. The helper SHALL check a separate BLAKE3 launch digest over the exact manifest bytes delivered over the channel, including the embedded review record.

#### Scenario: Dry run launches nothing
- **WHEN** a caller requests an elevated retry of a job's eligible failures as a dry run
- **THEN** the result lists the exact actions, their count, the digest and the number of consent prompts needed, and no helper process is started and no file changes

#### Scenario: A reviewed plan that changed is refused
- **WHEN** a caller applies with the digest from an earlier dry run after one source file was modified
- **THEN** the request is refused as changed and no consent prompt appears

#### Scenario: Ineligible items are listed, not silently dropped
- **WHEN** a selection contains two eligible failures and one remote failure
- **THEN** the plan contains two actions and reports the third as ineligible with its reason

### Requirement: Elevated work runs in a one-shot helper through the OS consent mechanism
Quickthorn SHALL remain unprivileged. Each elevated request SHALL launch one `quickthorn-elevate` helper process through the OS consent mechanism — Windows UAC through `ShellExecuteEx` with the `runas` verb, Linux polkit through `pkexec` with an action that requires authentication every time — and the helper SHALL exit after processing that one request. Quickthorn SHALL NOT install, start or keep any persistent elevated process, service or cached authorization. One request SHALL carry at most 4,096 actions and at most 1 MiB of manifest; larger selections SHALL be split into consecutive requests, each with its own consent. On macOS, and wherever no interactive session or consent agent exists, elevation SHALL report unavailable with a typed reason.

#### Scenario: One request, one prompt, one process
- **WHEN** a user retries three eligible failures with administrator rights and approves the prompt
- **THEN** exactly one helper process runs, performs the three actions, and has exited when the elevated job ends

#### Scenario: macOS reports unsupported
- **WHEN** an access-denied failure occurs on macOS
- **THEN** it reports `Ineligible` with reason `PlatformUnsupported` and no elevated control is offered

#### Scenario: No consent agent
- **WHEN** `pkexec` reports that no authentication agent is available
- **THEN** the elevated job ends with consent outcome `ConsentUnavailable` and no file changes

### Requirement: The helper executes only the digest-bound manifest
Quickthorn SHALL pass the BLAKE3 digest of the manifest on the helper's command line and SHALL deliver the manifest over an inherited (Linux) or first-instance named-pipe (Windows) channel, never through a file. The helper SHALL refuse to act when the received bytes do not match the digest, the launch deadline has passed, the nonce was already used, the requesting user does not match the manifest (Linux `PKEXEC_UID`; Windows pipe server SID), or on Windows the pipe server is not the Quickthorn process named in its arguments. The helper SHALL perform only the closed action kinds listed in the manifest, in order, with no recursion, wildcards, shell or path expansion, and SHALL write nothing outside the action targets.

#### Scenario: A tampered manifest is refused
- **WHEN** the manifest bytes received by the helper differ from the digest it was launched with
- **THEN** the helper performs no action and the elevated job ends with consent outcome `HelperRefused` naming a digest mismatch

#### Scenario: An expired request is refused
- **WHEN** the helper connects after the request's launch deadline
- **THEN** it performs no action and reports `HelperRefused` naming expiry

#### Scenario: A replayed request is refused
- **WHEN** a second helper connects with a nonce that was already served
- **THEN** Quickthorn refuses the connection and no action is performed

### Requirement: The helper refuses changed paths and link redirection
Before each action the helper SHALL resolve every path from the volume root with no-follow, handle-relative opens, SHALL refuse any symbolic link, junction, mount point or other reparse point anywhere on the path including the leaf (`LinkOnPath`), SHALL re-check the manifest's identity fingerprints on the opened handles (`Changed` on mismatch), and SHALL perform the mutation relative to the verified parent handle. It SHALL create destinations with no-replace semantics and replace only an existing destination whose exact fingerprint is in the manifest and whose original conflict decision was overwrite (`DestinationOccupied` otherwise). It SHALL refuse attribute changes and replacement of regular files with more than one hard link (`MultipleHardLinks`). File copies SHALL be staged in the verified destination parent and published atomically. Before publication a copy SHALL carry the source's modification time and, on Windows, its attributes and named streams when both volumes support them. On Linux it SHALL carry the permission bits without set-user-ID, set-group-ID, sticky, group-write or other-write. A folder created on Linux SHALL get the reviewed permission bits of the folder it copies, or `0755` when it copies none, under the same limits and always with full owner access.

#### Scenario: An elevated copy keeps the date and marks
- **WHEN** the helper copies a read-only file with an old modification time that Windows marked as downloaded from the internet
- **THEN** the copy has the same modification time, is read-only and carries the same mark

#### Scenario: An elevated copy never becomes writable by others
- **WHEN** the helper copies a Linux file whose permissions let everyone write to it
- **THEN** the copy can be written only by its owner

#### Scenario: A folder swapped for a link is refused
- **WHEN** after the manifest is built the destination folder is replaced by a symbolic link or junction to a system folder
- **THEN** the helper reports `LinkOnPath` for that action and writes nothing through the link

#### Scenario: A modified source is refused
- **WHEN** a source file's size or modification time changes between manifest construction and execution
- **THEN** that action reports `Changed` and the destination is not created

#### Scenario: Unexpected destination is not overwritten
- **WHEN** a destination appears that the manifest did not fingerprint
- **THEN** that action reports `DestinationOccupied` and the existing entry is unchanged

#### Scenario: A hard-linked file is not modified
- **WHEN** an elevated attribute change targets a regular file with two hard links
- **THEN** that action reports `MultipleHardLinks` and neither link changes

### Requirement: Consent and item outcomes are typed and declined consent changes nothing
An elevated job SHALL report one consent outcome from `Approved`, `ConsentDeclined`, `ConsentUnavailable`, `HelperRefused`, `LaunchFailed` and `Cancelled`, and for each action one item outcome from `Done`, `Changed`, `LinkOnPath`, `MultipleHardLinks`, `DestinationOccupied`, `StillDenied`, `Failed`, `NotAttempted` and `Unknown`. Declined or unavailable consent SHALL leave every file unchanged, SHALL NOT be retried automatically, and SHALL NOT suggest another destructive action. Cancelling while the OS prompt is open SHALL make an approved helper exit without acting.

#### Scenario: Declining the prompt
- **WHEN** the user declines the UAC or polkit prompt
- **THEN** the elevated job ends with `ConsentDeclined`, every action is `NotAttempted`, and the origin job's failures are unchanged

#### Scenario: Administrators can still be refused
- **WHEN** the helper is approved but the OS still refuses an action
- **THEN** that action reports `StillDenied` and later actions are still attempted

#### Scenario: Cancel during the prompt
- **WHEN** the user cancels the elevated job while the OS prompt is open and then approves the prompt
- **THEN** the helper performs no action and the job ends `Cancelled`

### Requirement: Elevated attempts are audited and are an undo barrier
Each elevated job SHALL be linked to its origin job and its history entry SHALL record the origin job, request digest, action count, consent outcome, start and end times, and a bounded per-item outcome window. Failure queries on the origin job SHALL report the linked elevated job and the item's elevated outcome. A completed elevated job SHALL record an unavailable-undo barrier, and undo SHALL never run elevated.

#### Scenario: History shows what was done with administrator rights
- **WHEN** an approved elevated job completes two of three actions
- **THEN** its history entry names the origin job, the digest, `Approved`, two `Done` items and the third item's typed outcome

#### Scenario: Undo is unavailable after an elevated change
- **WHEN** the latest completed mutating job is an elevated retry
- **THEN** global undo reports `Unavailable` with a reason saying the change was made with administrator rights

### Requirement: The helper is used only from an administrator-protected location
Quickthorn SHALL resolve `quickthorn-elevate` beside its own executable and SHALL report elevation unavailable (`HelperNotProtected`) unless the helper file and every ancestor directory are not writable by the current user or non-administrator groups, and `HelperMissing` when the file is absent. Release builds SHALL have no override; an unprotected helper MAY be allowed only in debug builds compiled with a dedicated development feature.

#### Scenario: Portable build cannot elevate
- **WHEN** Quickthorn runs from a folder the user can write, such as an extracted AppImage or a per-user directory
- **THEN** access-denied failures report `Ineligible` with reason `HelperNotProtected`

### Requirement: Elevated retry is drivable from quickthorn-cli with JSON and a dry run
`quickthorn-cli` SHALL expose `queue retry-elevated <JOB> [--item N...] [--dry-run] [--expect-digest D] [--json] --queue DIR` for a job's eligible recorded failures and `queue resolve-failure <JOB> --decision retry-elevated [--dry-run] [--json]` for its parked failure. JSON output SHALL include eligibility reasons, the manifest window, digest and prompt count for a dry run, and the elevated job id, consent outcome and item outcomes after an apply. The CLI SHALL wait until the elevated job ends and exit non-zero unless every action is `Done`.

#### Scenario: Dry run and apply from a script
- **WHEN** a script runs `queue retry-elevated 7 --dry-run --json`, then `queue retry-elevated 7 --expect-digest <digest> --json`, and the prompt is approved
- **THEN** the first output carries the actions and digest with no side effect, and the second reports the linked job id, `Approved` and `Done` for each action

#### Scenario: Declined consent from the CLI
- **WHEN** the prompt is declined during `queue retry-elevated`
- **THEN** the command reports `ConsentDeclined` in JSON and exits non-zero with no file changed

### Requirement: Desktop and TUI offer elevated retry only when available
The desktop and the TUI SHALL show **Retry with administrator rights** on a parked failure card (local key **E**) and in a job's Details → Issues view for eligible finished failures only when the engine reports it available, and SHALL otherwise show the typed reason in plain words. Choosing it SHALL first show Quickthorn's confirmation of the exact actions; confirming SHALL request OS consent. While the prompt is open the elevated job SHALL be shown as waiting for administrator approval, the workspace SHALL stay usable, and the final consent and item outcomes SHALL be shown.

#### Scenario: Unavailable offer shows a reason
- **WHEN** a parked access-denied failure is ineligible because the helper is not protected
- **THEN** the card shows no elevated button and explains that this installation cannot ask for administrator rights

#### Scenario: The workspace stays usable while waiting
- **WHEN** the OS prompt is open for an elevated job
- **THEN** other jobs continue and the panes remain navigable after the confirmation closes
