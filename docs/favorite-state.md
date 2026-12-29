# Machine-local favorite state

The sidecar beside the resolved favorites file is `<stem>-state.toml`. For
example, `QUICKTHORN_HOTLIST_FILE=/x/fav.toml` selects `/x/fav-state.toml`.
Its native filename is retained without converting it through display text.
Missing state is empty and reading it creates no file, directory or lock.
Favorites schemas 2–4, their bytes, metadata revision and Undo are independent.
Do not export, import or share the sidecar with favorites.

See [the checked example](../crates/quickthorn-core/hotlist-state.toml.example) and
[the v1 value-model schema](../crates/quickthorn-core/hotlist-state.schema.json).
The health-only example uses the Projects ID from
[the favorites example](../crates/quickthorn-core/hotlist.toml.example).
[The settings example](../crates/quickthorn-core/settings.toml.example) enables
`favorites.record_health`. All three are checked together through their real
loaders. The sample date is illustrative; identities and target digests must
be captured on the local machine rather than copied from an example.
The Rust loader additionally checks calendar validity, unique IDs, numeric
order overflow, paired events, identity guards and the derived latest outcome.
Documents are limited to 10,000 records and 4,194,304 encoded/read bytes.
Unknown fields and inconsistent records are rejected without truncation.

The v1 header is `version = 1`, `health_epoch` (0 through i64::MAX), and
`health_enabled`. Each `[[favorite]]` has an exact existing favorite `id`,
optional health, and an optional capture group: `target`, `captured_order`,
and exactly one of `identity` or `identity_unsupported`.

Identity keys use `quickthorn_platform::folder_identity`'s validated bounded serde.
Windows volume/object keys have 8/16 bytes; macOS has 16/8; Linux has 8/8.
All keys are lowercase hex. macOS/Linux require `guard_seconds` and
`guard_nanos` (0 through 999,999,999); Windows forbids both.
Raw identity keys stay in this sidecar and never enter frontend observations.

Target digests are `blake3:` followed by 64 lowercase hex digits. The hash
input is `helm.favorite-local-target.v1` plus a NUL, the u32 little-endian
component count, then each component's tag, u32 little-endian byte length,
and exact payload. Tags are 0 for UTF-8 text, 1 for decoded `unix-bytes`,
and 2 for decoded `windows-utf16le`. Existing target validation rejects
foreign native encodings and invalid components. Labels, presets, aliases,
runtime mounts, display text, canonicalization and case folding do not enter
this digest.

Observation orders contain decimal-string `completed_unix_ns` and a random
128-bit lowercase-hex `nonce`. Writers allocate them under the OS lock,
strictly above durable orders even after clock rollback. Overflow and secure
OS entropy failure drop the update with a typed nonfatal diagnostic.
An unchanged capture retains its order and does not publish.

Health uses local calendar strings `YYYY-MM-DD`, with paired
`last_success`/`success_order` and
`last_failure`/`failure_order`/`last_failure_cause`. Each event keeps the
maximum `(day, order)`; its cause remains paired. `last_outcome` derives
from these winning events. Exact conflicting ties are invalid. Repeated
same-day success does not publish while the current latest outcome is
success; success after failure advances the order. The closed causes are
`not_found`, `not_a_folder`, `access_denied`, `volume_unavailable`,
`io_error`, `unsupported_target`, `connection_missing`, `unreachable`,
`authentication_failed`, and `host_key_rejected`.

Health updates carry the activation's epoch and a fixed-size guard of the
favorite's exact typed targets. Ordinary writes retain the durable epoch and
enabled flag. Stale target/epoch updates are dropped; disabled recording
cannot be implicitly reenabled. Identity capture remains independent of
health recording.

All writers use the separate persistent `<sidecar>.lock`, waiting at most
two seconds. They reload, validate, merge, prune, bound-check and atomically
replace through a unique sibling while holding that lock. Lock files are
never unlinked. Physical capture holds this same lock from current-target
validation through completion, revalidation and publication. A blocked
capture retains the lock until the OS call actually returns; competing
writers drop their update after the bounded wait. Favorites metadata writers
remain independent, so capture reloads favorites after the physical call.
Only a newly validated current favorites snapshot authorizes pruning.
This read does not acquire the favorites lock or migrate legacy documents;
legacy favorites must be migrated by the normal favorites owner first.

The store returns `FavoriteStateDiagnostic` separately from `FavoriteError`.
`load()` is strict inspection: malformed input stays untouched and returns an
error. Startup and explicit off-lock refresh must use `load_observed()`, whose
`FavoriteStateLoad` includes the loaded document, a separate diagnostic, and
whether corruption was successfully recovered. Missing/valid loads do not
create the parent or lock. No load performs provider or identity I/O.

Recovery first reads at most 4 MiB + 1 byte. It acquires the same persistent
state lock and re-reads before moving corrupt input to `<sidecar>.corrupt`,
atomically replacing an older file at that native sibling. A valid or newer
replacement discovered under the lock wins and is left intact. There is no
pre-delete of the source or previous copy. Failed preservation leaves both
originals untouched and prevents recording over the rejected source. A lock
failure drops only that attempted recovery/update. Successful set-aside
returns empty observations with the original diagnostic and no publication;
a later meaningful update can publish v1. A writer that recovers and then
publishes reports the recovery diagnostic in `FavoriteStateWrite.diagnostic`.
Recovery alone is not an explicit durable health clear.

Future-version recognition runs before the byte limit or v1 schema check.
The header budget is the initial 8,192 bytes. A readable header is a valid
UTF-8 TOML prefix ending at a newline within that budget, or at EOF for a
shorter file, with a root `version` integer greater than 1. Earlier valid
root assignments, blank lines, comments, CRLF, quoted/escaped keys and TOML
integer spellings (`+2`, `0x2`, `0o2`, `0b10`, `2_0`) are supported. Table
scope and multiline strings follow the TOML parser, so nested keys and
version-looking string/comment contents do not declare a newer version.
Malformed/absent/string/float version values are not readable newer headers.
No unbounded search for a later header occurs. A full bounded document that
subsequently validates as a newer version also disables recording. Otherwise
malformed/oversized input without a readable header follows recovery policy.

A readable newer header leaves the source untouched even if its remainder
is oversized or invalid for this build. Only the bounded header bytes are
read in this case. Strict inspection, observed loading and writers all latch
the store and its clones read-only. Removing or replacing the file does not
reset that latch; a newly constructed store/session can reevaluate it.
Runtime owners must retain the same store instance/clones throughout the
session. Health writes and identity capture check the latch before locking
and before physical capture/publication. No rejected write reports success.

Parser/schema diagnostics contain only a fixed error category and numeric
byte location; parser source snippets, raw keys and raw identity payloads
must never reach frontend diagnostics. OS lock, I/O, entropy, overflow and
bounds failures are typed nonfatal sidecar errors. They preserve the last
valid state and never change favorites bytes/revision or metadata mutation
results. Clone-shared counters record actual read attempts, bytes read,
atomic write attempts and successful publications.

Workspace uses one bounded background writer for startup loading, state
refresh, health and identity capture. Durable Add, target Edit and Undo compare
the actual transaction's before/after targets; unchanged operations and
metadata-only edits never capture. A successful saved favorite listing also
captures when its original saved target is one literal local folder, including
a view preset. Templates, pairs, project places and saved connections remain
ineligible even when their resolved destination is native-local. The existing
missing-folder creation/resume flow currently serves templates, so its successful
native-local listing remains capture-ineligible.

Capture jobs retain compact ID/guard/route/health provenance, never full records
or targets. The writer reloads the current target, resolves the shared mounted
provider and calls that provider's `to_os_path` with its mounted-relative path.
Projection and capture both run inside the persistent state transaction, away
from Workspace. A provider that refuses native projection records the typed
`non_local_route` reason without any physical identity call. Target, routing
revision and admission checks reject stale work before physical capture and
durable publication, including work that returns after logical cancellation.
A later ordinary navigation can cancel capture after a listing has completed
while preserving that listing's already-valid health success. Incomplete work,
explicit cancellation and changed saved targets keep their common rejection fence.

Each eligible successful listing retains its own capture trigger independently
of health coalescing, same-day skipping or disabled health. Its optional health
success shares the capture publication; a stale/disabled health epoch skips
only health. Capture/projection failure preserves current identity, records a
separately valid health success, and retains a nonfatal capture diagnostic.
Unchanged identity/refusal and current-identity AccessDenied preserve the old
capture order without a physical write. Cached identity is suppressed when its
digest no longer matches; durable ineligible retargets clear the capture group
without physical identity work. Startup and explicit refresh never capture.
An explicit eligible open while initial state is still loading retains a compact
capture admission behind that load. It records no health event with an unknown
epoch; a newer-version latch still prevents physical capture and publication.

Settings schema 1 and the typed settings API carry `[favorites] record_health`,
defaulting to true for absent sections and fields. `quickthorn-cli settings set
favorites.record_health false` resolves `QUICKTHORN_HOTLIST_FILE` as a native path
and clears that store's sibling sidecar. Disable immediately hides local health
and invalidates health permissions while preserving capture ownership. It saves
false before attempting the serialized durable clear. A failed clear reports a
settings refusal with a separate sidecar diagnostic; false remains the restart
barrier. Enable clears any pending history, advances the epoch and saves true
only after the state transition succeeds. An older enable cannot overwrite a
newer disable. Idempotent true and unrelated preference updates preserve health.
Delayed settings completions apply the latest saved navigation controls and keep
newer health intact.
The prepared desktop/TUI path loads, validates, saves and waits outside Workspace;
legacy theme/exclusion writes share the settings write gate, which is never
held through a state wait. Settings work performs no physical identity capture.

Cached Hotlist, Favorite, search and quick-menu observations expose optional
health and a closed identity status: `recorded`, `not_yet_recorded`,
`unsupported` with a typed reason, or `not_applicable` for an ineligible target
such as a remote connection. They never expose raw identity keys or trigger sidecar,
provider or identity I/O. Explicit missing-local-favorite activation alone starts
bounded resolution; `hotlist.relocate` performs fresh verification before Update
or Open once. Update uses the normal revision-checked edit and Undo. Open once
does not record favorite health or identity. See the
[user flow and support limits](user-guide.md#favorite-health-and-moved-folders)
and [same-process CLI loop](running-quickthorn.md#favorite-relocation-cli-loop).

The executed CLI loops
cover Windows NTFS and Linux ext4 with fresh-process persistence checks. Desktop
and terminal consume the same core observations and confirmation command. Native
macOS was skipped by explicit user waiver; portable policy and Apple-target
compilation are separate evidence. Final change-wide verification remains a
separate release step.
