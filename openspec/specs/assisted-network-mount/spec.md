# assisted-network-mount Specification

## Purpose
MVP NAS browsing via OS-mounted SMB/NFS as Network Locations (assisted mount; no in-app SMB / no GPL in default build).
## Requirements
### Requirement: Assisted OS mount is the MVP NAS path
Quickthorn SHALL treat OS-mounted SMB/NFS (and platform-equivalent network volumes)
as the Phase 5 Tier 3 MVP way to browse a NAS: users mount with the OS; Quickthorn
enumerates those mounts as Locations with kind **network** and opens them
through the local VFS provider. The default product build MUST NOT depend on
libsmbclient or other GPL-linked SMB libraries, and MUST NOT ship an in-app
SMB wire-protocol provider until a separate change records a pure-Rust
viability decision.

#### Scenario: Network Location opens via local provider
- **WHEN** the platform enumerates an OS network mount (e.g. cifs/nfs/smbfs,
  mapped/UNC, or a Linux GVfs `smb-share:` directory) and the operator opens that Location
- **THEN** the pane navigates to that root and listing is served by the local
  provider (not an in-app SMB client)

#### Scenario: Linux GVfs SMB share directories are network Locations
- **WHEN** Linux `/proc/mounts` includes a `fuse.gvfsd-fuse` root and that root
  contains a directory named `smb-share:server=…,share=…`
- **THEN** Quickthorn lists that share directory as a network Location and MUST NOT
  list the GVfs FUSE parent as the matching Location

#### Scenario: Default build stays free of GPL SMB deps
- **WHEN** Quickthorn is built with default features
- **THEN** the dependency graph does not include libsmbclient bindings or
  other GPL-linked SMB client crates for product code

### Requirement: Operator can verify network mounts are visible
`quickthorn-cli` SHALL provide a way to list only network-classified drive entries
and optionally fail when none are present, so operators can confirm an
assisted mount is visible to Quickthorn without opening a full workspace session.

#### Scenario: Filter drives to network kind
- **WHEN** the operator runs `quickthorn-cli drives --kind network`
- **THEN** only entries whose volume kind is network are printed (one root
  path per line)

#### Scenario: Require at least one network mount
- **WHEN** the operator runs `quickthorn-cli drives --kind network --require-network`
  and the probe returns zero network entries
- **THEN** the process exits non-zero with an actionable error on stderr

#### Scenario: Fixture-backed network location product loop
- **WHEN** the assisted-network e2e script runs against a drives fixture that
  includes a network root with a marker file
- **THEN** `query locations` shows that network Location and `locations.open`
  followed by `query window` shows the marker (CI needs no real NAS)

### Requirement: SMB assistance prepares an OS-owned mount handoff

Quickthorn SHALL accept an explicit SMB host and share name and produce a bounded,
non-secret assistance plan containing the current OS, a canonical
`smb://host/share` URL, an exact copyable platform command, and a structured
invoke argv that matches that command. Quickthorn MUST validate the host/share,
encode the share as one URL segment, and MUST NOT request, store, or accept
SMB credentials. Quickthorn MAY spawn the structured argv or the platform URL
handler as specified by the Open sequence; it MUST NOT parse the copyable
command string through a shell.

#### Scenario: Valid host and share produce one canonical plan
- **WHEN** assistance is requested for host `nas.local` and share `Team Files`
- **THEN** the plan contains `smb://nas.local/Team%20Files` and the current platform's exact copyable command

#### Scenario: Invalid endpoint is refused before launch
- **WHEN** the host or share is empty, contains controls, or would escape its URL component
- **THEN** Quickthorn returns a typed validation error and invokes no opener or mount process

#### Scenario: Plan contains no credential channel
- **WHEN** an assistance plan crosses the API or CLI boundary
- **THEN** its schema contains only OS, URL, and command fields and no username, password, secret, or credential field

### Requirement: Headless SMB assistance uses the product planner

`quickthorn-cli` SHALL expose a preview command using the same assistance planner as
the desktop. Preview SHALL be the default. An explicit `--open` flag SHALL run
the Open sequence without a pane using the planner mount argv and inherited
stdio (so a TTY can prompt), refresh network Locations, and report success
only when a matching network Location is listed.

#### Scenario: CLI preview is inert and stable
- **WHEN** the operator runs `quickthorn-cli smb-assist nas.local Public`
- **THEN** stdout contains stable OS, URL, and command lines and no process is launched

#### Scenario: CLI open succeeds only when a Location appears
- **WHEN** the operator supplies `--open` for a valid plan and a matching network Location is listed after the wait
- **THEN** the command exits 0 and names that Location

#### Scenario: CLI open reports opener failure
- **WHEN** the operator supplies `--open` and the mount argv fails within the wait bound with no matching Location listed
- **THEN** the process exits non-zero with the opener reason and does not print a success line

### Requirement: Open sequence navigates a matching network Location

`locations.open_smb_assist` SHALL accept host, share, and an optional target
pane. If a network Location already correlates to that host/share, it SHALL
open that Location only when the captured target pane/tab/route intent remains valid and MUST NOT start a mount.
Otherwise it SHALL start the platform mount for the rebuilt plan URL with
the interactive wait bound (five minutes), refresh OS network Locations, and
open a newly correlated Location only when that captured intent remains valid. On Linux
desktop, that mount SHALL use GIO `mount_enclosing_volume` with GTK
`MountOperation` so the session can show the OS credential dialog. Quickthorn
MUST NOT read or store the SMB password. CLI Open SHALL use the planner
`gio mount` argv with inherited stdio so a terminal can prompt. A matching
Location after invoke SHALL count as success even if the mount reported
failure. A typed opener error with no matching Location, or a missing
Location after a successful mount, SHALL leave the pane unchanged. Quickthorn
MUST NOT claim it mounted the share.

#### Scenario: Already-mounted share opens the pane without spawning
- **WHEN** a network Location whose label or root matches the host/share is already listed and the command includes a pane
- **THEN** that Location is opened in the pane and no mount argv or URL handler is spawned

#### Scenario: Already-mounted GIO or gio result is not a failure
- **WHEN** GIO or `gio mount` reports that the location is already mounted
- **THEN** Quickthorn treats that as mount success and opens a matching network Location when listed, including a Linux GVfs `smb-share:` path

#### Scenario: Linux desktop Open shows the OS credential dialog
- **WHEN** the desktop Open command runs on Linux and a matching Location is not already listed
- **THEN** GVfs is asked to mount via GTK MountOperation (not a stdio-captured `gio` child) and a matching Location listed after the wait is opened in the supplied pane

#### Scenario: Successful handoff opens the pane
- **WHEN** the mount argv is invoked and a matching network Location is listed after refresh
- **THEN** the command opens that Location in the supplied pane

#### Scenario: Child error with listed Location still succeeds
- **WHEN** the mount reports failure and a matching network Location is listed after refresh
- **THEN** the command succeeds and opens that Location when a pane is supplied

#### Scenario: Missing Location is a typed failure
- **WHEN** the mount reports no error and no matching network Location is listed after the wait
- **THEN** the command fails with a typed share-did-not-appear error and the pane path is unchanged

Target capture and validation SHALL apply to direct, saved and attempt-based Open, including legacy compatibility entry points. Stop waiting SHALL abandon that subscriber's navigation; a later exact mount SHALL be listed without stealing a changed or closed tab. A successful child exit without an exact Location SHALL remain a typed failure.

### Requirement: Startup remount uses planner argv

When auto-reconnect runs for a saved SMB connection, Quickthorn SHALL run the same
Open sequence as interactive Open (skip spawn when listed; invoke mount argv;
matching Location wins after a failed child) with the short wait bound
(~2 seconds), no credentials, no credential dialog, and MUST NOT open a pane.
Failures SHALL be collected in the existing secret-free auto-reconnect report.

#### Scenario: Flagged SMB records a mount argv invoke
- **WHEN** workspace open auto-reconnects a saved SMB entry with `auto_reconnect = true`
- **THEN** the mount argv is invoked for that plan URL unless a matching Location was already listed, and a matching Location, if listed after the wait, is registered as a success nickname

### Requirement: Explicit SMB Open requires an exact share match
Interactive Open, saved connect and startup reconnect SHALL reuse an existing mount only when canonical structured server and share identity match the requested endpoint. An existing sibling share or similarly named host/share MUST NOT satisfy the request. The platform SHALL preserve authoritative SMB endpoint data from mount sources or GVfs/UNC identities through core projection; display labels MUST NOT be parsed as authority.

#### Scenario: Public is not Storage
- **WHEN** Storage is mounted and an Open requests Public on the same server
- **THEN** Storage is not reused and the OS is asked to connect Public unless Public itself is already mounted

#### Scenario: Similar names do not match
- **WHEN** mounted endpoints differ by a host or share prefix/suffix
- **THEN** matching does not treat those endpoints as equal

#### Scenario: Endpoint metadata is unavailable
- **WHEN** a network mount has no trustworthy SMB endpoint identity
- **THEN** it remains openable by Location id but is not claimed as a match for an explicit SMB endpoint

### Requirement: Late OS mount reconciliation preserves abandoned navigation
The shared attempt coordinator SHALL reconcile exact SMB mounts after OS completion while respecting caller cancellation and captured tab generation. It SHALL never substitute another tab or infer success from an OS window closing.

#### Scenario: Abandoned system sign-in
- **WHEN** the user selects Stop waiting and the OS later returns a matching mount
- **THEN** the mount is listed but the abandoned pane intent is not executed
