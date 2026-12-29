# locations Specification

## Purpose
TBD - created by archiving change phase-5-locations-os-network. Update Purpose after archive.
## Requirements
### Requirement: Location model for browsable roots
`quickthorn-core` SHALL define a `Location` as a browsable root with a stable string id, display label, kind (**system, local, network, or remote**), a root path usable with the VFS mount table, and optional raw total and available byte counts. For OS mounts the root remains an absolute filesystem path for LocalProvider and capacity is copied from the cached platform drive entry. For connected remotes the root identifies the mounted remote Location (opaque/stable id path) served by the remote provider and capacity remains unknown. Location ids MUST be derived deterministically so the same OS mount or same remote connection identity yields the same id across refreshes in one process.

#### Scenario: Id stable across refresh
- **WHEN** the same mount root is present in two consecutive drive snapshots
- **THEN** the Location id for that root is identical in both `locations.list` results

#### Scenario: Kind reflects volume classification
- **WHEN** the platform marks a mount as network
- **THEN** the corresponding Location kind is network

#### Scenario: OS capacity survives mapping
- **WHEN** a platform drive entry has total and available bytes
- **THEN** the corresponding Location has the same raw values

#### Scenario: Connected SFTP is remote kind with unknown capacity
- **WHEN** an SFTP connection is registered as a Location
- **THEN** its kind is remote and both capacity values are absent

### Requirement: Registry lists OS drives as Locations
The workspace SHALL expose a locations list built from the platform drive cache (system, local, and network OS mounts). An explicit refresh MUST re-probe the platform cache before listing. Partial platform enumeration errors MUST NOT drop successfully enumerated locations.

#### Scenario: List includes system root
- **WHEN** `locations.list` runs against a probe that returns a system root
- **THEN** the result includes a Location for that root

#### Scenario: Refresh picks up a new mount
- **WHEN** a new mount appears in the probe and locations are refreshed then listed
- **THEN** the new Location appears in the list

### Requirement: Open location navigates a pane
`locations.open` SHALL accept a location id and navigate the target pane’s active tab to that Location’s root. An unknown id MUST return a typed error without changing the pane path. Opening MUST use the existing navigation/listing path against whatever provider the MountTable resolves — **LocalProvider for OS roots, SFTP (or other remote) provider for remote Locations** — not a special UI-only remote mode.

#### Scenario: Open moves pane to root
- **WHEN** `locations.open` runs with a known id for `/mnt/nas`
- **THEN** the target pane’s path is `/mnt/nas` (or the platform-normalized equivalent)

#### Scenario: Open remote uses SFTP mount
- **WHEN** `locations.open` runs with a connected remote Location id
- **THEN** the pane path becomes that Location’s root and listing entries come from the SFTP provider

#### Scenario: Unknown id refuses
- **WHEN** `locations.open` runs with an id not in the current registry
- **THEN** a typed error is returned and the pane path is unchanged

### Requirement: Docs describe assisted NAS mount workflow
Product documentation SHALL describe how to mount an SMB (or NFS) share with
the OS on Linux, macOS, and Windows, then list and open it in Quickthorn as a
network Location (`query locations` / `locations.open`), contrasting this
with in-app SFTP (`locations.connect`).

#### Scenario: Running-quickthorn covers assisted mount
- **WHEN** an operator follows `docs/running-quickthorn.md` assisted-network section
- **THEN** they can mount a share outside Quickthorn, see `kind=network` in
  `query locations` (or `quickthorn-cli drives --kind network`), and open it into a
  pane

### Requirement: Discovered SFTP feeds connect targets
Discovered `_sftp-ssh._tcp` services SHALL be exposable as connect-target
metadata (host, port, instance label) suitable for a subsequent
`locations.connect` without inventing a new Location kind. Discovery MUST NOT
perform authentication or store credentials.

#### Scenario: Discover then connect shape
- **WHEN** discover returns an SFTP service at host `nas.local` port `22`
- **THEN** the discover result includes host and port that a caller can pass to
  `locations.connect` (credentials still resolved per credentials-keychain rules)

### Requirement: Discovered SMB correlates with network Locations
Discovered `_smb._tcp` services SHALL be surfaced as server browse targets. When a current network Location has the same canonical SMB server identity, discovery MAY include a correlated Location id as advisory metadata. Discovery MUST NOT mount SMB in-process or register an unmounted share as a Location.

A discovered server and a mounted share are distinct objects. Consumers SHALL deduplicate the same server and the same share independently, retaining server browsing even when one or more shares are mounted. Labels and host substrings MUST NOT authorize share connection matching.

#### Scenario: Unmounted SMB is hint-only
- **WHEN** discover finds an SMB service and no share is mounted
- **THEN** the server is available for explicit browse/setup without creating a mounted Location

#### Scenario: Mounted SMB keeps server access
- **WHEN** discovery identifies Atheneum and Storage is already mounted
- **THEN** the server browse action remains available and Storage appears once as a directly openable share

#### Scenario: Multiple mounted shares
- **WHEN** Storage and Public belong to the same server
- **THEN** they retain separate share identities under one server instead of replacing each other

### Requirement: Locations expose pure cached availability
`LocationAvailability::{Available, Unavailable, Unknown}` SHALL describe only known
current reachability/availability. A pure projection SHALL consume only cached drive
inspection/classification, mounted-location ids, and saved `connected` state; its
interface MUST accept no provider/probe, timer, or event handle. System/local and
mounted SFTP Locations are Available. A network Location with a successful cached
inspection is Available, a deterministic cached access failure is Unavailable, and an
inconclusive or absent reachability fact is Unknown.

#### Scenario: Cached local and mounted SFTP facts are available
- **WHEN** core projects a system/local root or mounted SFTP Location from cached state
- **THEN** it reports `Available` without I/O

#### Scenario: Reachable network is available
- **WHEN** core projects an OS network Location with a successful cached inspection fact
- **THEN** it reports `Available` without probing the root again

#### Scenario: Deterministically unreachable network is unavailable
- **WHEN** core projects an OS network Location with a cached access-failure fact
- **THEN** it reports `Unavailable` while retaining the Location row

#### Scenario: Inconclusive network remains unknown
- **WHEN** core projects an OS network Location without a conclusive cached reachability fact
- **THEN** it reports `Unknown` and is not described as offline

#### Scenario: Pure boundary excludes status machinery
- **WHEN** the availability projection is unit tested
- **THEN** its inputs are only cached classification, mounted ids, `connected`, and cached reachability, so no provider/probe, timer, or event capability can be invoked

### Requirement: Saved connections correlate without conflating action state
Each saved connection SHALL retain `connected`, carry the deterministic `location_id` used by its mounted Location, and carry availability separately. Connected saved SFTP is Available; disconnected saved SFTP is Unknown, not Unavailable. Deduplication and open/connect action selection SHALL use `location_id` plus mounted/connected facts, never availability.

#### Scenario: Connected connection shares mounted identity
- **WHEN** a saved SFTP connection has a mounted Location
- **THEN** both query results carry the same `location_id`, and the mounted representation/open action wins

#### Scenario: Disconnected connection remains actionable and unknown
- **WHEN** a saved SFTP connection is disconnected and has no mounted Location
- **THEN** it reports `connected=false` and Unknown availability, and deterministic action state offers connect without calling it offline

### Requirement: Mounted SFTP Locations retain human connection identity
A direct SFTP connection SHALL register a remote Location labelled by core-owned server
identity. Connecting a saved entry, including auto-reconnect, SHALL register the same
deterministic Location id/root but replace its visible label with the saved nickname.
Provider identity SHALL refine SFTP paths from the longest matching mounted remote
Location and SHALL NOT look up or compose labels in a frontend.

#### Scenario: Saved connection nickname becomes mounted label
- **WHEN** saved connection `work-box` connects successfully
- **THEN** its mounted remote Location keeps the deterministic SFTP id/root and uses `work-box` as its label

#### Scenario: Direct connection has server fallback
- **WHEN** a direct SFTP connection succeeds without a saved nickname
- **THEN** its mounted Location label identifies `user@host` and includes the port only when it is non-default

#### Scenario: Nested remote path keeps mount identity
- **WHEN** pane chrome is queried below a mounted SFTP root
- **THEN** longest-prefix refinement returns that remote Location label without probing or reading credentials

### Requirement: A network Location's label is its human name
A Location mapped from a platform drive entry SHALL carry that entry's label
unchanged. Because the platform layer now supplies a human label for GVfs SMB
shares, the Location — and therefore the pane header, the locations menu, and any
other consumer of `Location::label` — presents the human name rather than the
mount-protocol directory name.

Location **identity** SHALL remain derived from the normalized root path, not from
the label, so a label change never changes a Location's id or splits it in two.

#### Scenario: Location presents the platform's human label
- **WHEN** a Location is mapped from a drive entry whose label is a parsed share name
- **THEN** the Location's label is that human name

#### Scenario: Label does not participate in identity
- **WHEN** two Locations are derived from the same root but with different labels
- **THEN** they share the same id
