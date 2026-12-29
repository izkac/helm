# connection-attempts Specification

## Purpose
Core-owned bounded connection attempts: attempt identity, typed stages, subscriber sharing, cancellation and separate connection/open/save/keychain outcomes for saved and ad-hoc network connections.

## Requirements

### Requirement: Core owns bounded observable connection attempts
Core SHALL own attempt IDs, endpoint/auth/action context, typed stages, generation, deadline, subscribers and separate connection/open/save/keychain outcomes. Slow provider/OS work SHALL run outside the workspace lock. Admission SHALL cap at 32 pending attempts, 32 subscribers per attempt and 128 retained terminal results, with no eviction of pending work. Terminal windows SHALL default to 64 and cap at 128; oversize/admission overflow SHALL return typed errors. Human-input waits SHALL hold no worker/network lock and end when the last interested subscriber leaves.

#### Scenario: Local work proceeds
- **WHEN** a fake OS connection is held pending
- **THEN** a local listing/navigation command completes without releasing the remote worker

#### Scenario: Bounded admission
- **WHEN** 32 distinct attempts are pending and another distinct attempt starts
- **THEN** core returns Busy without spawning unbounded work

#### Scenario: Typed stages
- **WHEN** the provider needs credentials or awaits an OS mount
- **THEN** query exposes that stage without interpreting an error string or invented percentage

### Requirement: Shared attempts preserve subscriber and identity boundaries
Compatible attempts SHALL share work only for the exact endpoint/account/auth context/action. Each subscriber SHALL retain independent tab/route generation, save intent and credential-storage consent. Incompatible connect/disconnect SHALL serialize; ambiguous mounts SHALL require explicit selection. Closing one subscriber MUST NOT cancel other interested subscribers.

#### Scenario: Two panes one endpoint
- **WHEN** left and right start compatible opens and left closes its prompt
- **THEN** the right request remains valid and only its surviving navigation can complete

#### Scenario: Different accounts
- **WHEN** two opens use different SFTP accounts on the same host
- **THEN** they do not share authentication or mount identity

#### Scenario: Different saving choices
- **WHEN** two subscribers share transport but only one requests saving
- **THEN** only that subscriber's record and explicit credential consent are persisted

### Requirement: Attempt completion cannot steal a changed tab
Every navigation intent SHALL capture pane, tab ID and route generation. A late/cancelled completion SHALL reconcile mount facts but MUST NOT replace a closed, changed or repurposed tab. Explicit Open SHALL remain available after successful connection when the original navigation is no longer valid. Retried stale commands SHALL not execute a second mount merely to acknowledge completion.

#### Scenario: Tab moved
- **WHEN** the user navigates to Home while mount work is pending
- **THEN** the mount can become listed but Home remains active until an explicit Open

#### Scenario: Tab closed
- **WHEN** the target tab closes before successful connection
- **THEN** no sibling tab is chosen as a substitute

### Requirement: Cancellation distinguishes stopping work from stopping observation
Cancellation SHALL stop cancellable workers and produce a typed terminal outcome. For an external OS window that cannot be cancelled, Stop waiting SHALL abandon the subscriber's intent, state that the system window may remain, and prevent late navigation. Existing platform wait bounds SHALL remain enforced, including five-minute interactive and short silent SMB handoff limits.

#### Scenario: Late OS mount
- **WHEN** Stop waiting is chosen and the OS later mounts the share
- **THEN** the catalogue updates without reopening or navigating the cancelled request

#### Scenario: Cancellable connection
- **WHEN** the last subscriber cancels an in-flight cancellable attempt
- **THEN** worker resources are released and the attempt reaches a terminal cancellation

### Requirement: Completion records connection navigation and persistence separately
Attempt results SHALL separately report connection, target folder open, shortcut persistence and requested keychain write. Save only SHALL perform no network work. Retry save/keychain/open SHALL retry only that failed operation using current identity and explicit consent, never silently repeating successful connection. Failed sign-in SHALL never store its password.

#### Scenario: Save failed after connect
- **WHEN** the matching mount opens successfully but shortcut storage is denied
- **THEN** Connected but not saved offers Retry save and Continue without saving and keeps the mount

#### Scenario: Folder denied
- **WHEN** authentication succeeds but the starting folder is denied
- **THEN** Choose folder or Retry listing is offered without classifying the server offline

#### Scenario: Keychain write fails
- **WHEN** successful sign-in requested password storage but the store write fails
- **THEN** connection remains usable and remembered-password status is false with a separate actionable reason

### Requirement: Attempts preserve provider trust and secret boundaries
SFTP SHALL validate server identity before using credentials, distinguish unknown from changed keys and preserve changed-key refusal. Keychain password storage SHALL require explicit consent and successful authentication. SMB SHALL delegate authentication to the OS without Quickthorn password arguments. Snapshots, diagnostics, structured stores and logs MUST be secret-free; secret drafts SHALL clear on dismissal and never be accepted inside endpoint URLs.

#### Scenario: Unknown server
- **WHEN** an explicit SFTP attempt presents an unknown key
- **THEN** actual host/port/algorithm/fingerprint and explicit trust choice are required before authentication

#### Scenario: Changed key
- **WHEN** the key differs from known_hosts
- **THEN** connection is refused and no override is exposed

#### Scenario: Password URL
- **WHEN** an address includes a password
- **THEN** validation rejects it before network dispatch and reports no secret in the error

### Requirement: Failed-folder retries preserve their owner outside the workspace borrow
Registered `connections.attempt.retry_listing` SHALL admit only the failed folder half of its retained successful connection. Command success SHALL mean admission, never folder success. Observation SHALL expose the same addressed attempt ID and immutable original admission generation as exclusive Pending `opening`, while core retains its independent connection/open/save/keychain outcomes and live credential privately. The existing bounded worker lifecycle SHALL probe metadata and listing through the captured concrete provider and relative path outside the workspace borrow. Completion SHALL validate the original owner and current exact Location/root/remote identity/provider ownership before changing only folder access. Retry SHALL start no new connection attempt or explicit re-authentication or remount, and SHALL perform no navigation, shortcut write or keychain write. Existing provider reconnect/backoff SHALL remain unchanged.

#### Scenario: Admitted retry leaves local work responsive
- **WHEN** the registered retry caller has returned admission and its mounted provider remains held
- **THEN** an ordinary registered local navigation command completes while the provider remains held, and an addressed query exposes Pending opening without a false terminal success

#### Scenario: Retry outcomes retain independent halves
- **WHEN** the folder remains denied or later becomes listable
- **THEN** the terminal folder result reflects that actual outcome, the same connection/open/save/keychain halves remain authoritative, and an explicit Open remains separate from probing

#### Scenario: Retention cannot evict a pending retry owner
- **WHEN** other attempts complete while the folder probe is pending or reconcile earlier in the same completion batch
- **THEN** terminal retention keeps its existing 128-result bound without evicting the pending owner or pruning its authenticated credential, and an explicit fresh-consent keychain retry can still use the original credential after reconciliation

#### Scenario: Duplicate and cancelled workers share the bounded resource budget
- **WHEN** a retry is active or its cancelled worker has not reported and been reaped
- **THEN** duplicate or reused owner admission is refused truthfully, and the shared 32-resource budget counts unique pending/retry/unreaped worker IDs once without evicting pending work

#### Scenario: Cancellation expiry and stale mounts cannot revive work
- **WHEN** a retry is cancelled, expires, loses its workspace or observes a removed/replaced mount or a stale owner completion
- **THEN** core preserves the separate halves with a truthful folder refusal where an owner remains, prevents late publication or navigation, and reaps completed worker resources without remounting

#### Scenario: Existing consumers observe the admission lifecycle
- **WHEN** CLI or the existing Desktop editor submits an addressed folder retry
- **THEN** ordinary CLI exec settles work, exec-nowait permits pending observation, and the Desktop observer and connecting-step poll consume pending then terminal folder outcomes while duplicate retry admission is disabled
