# platform-drives Specification

## Purpose
TBD - created by archiving change phase-2a-core-ui-state. Update Purpose after archive.

## Requirements

### Requirement: Drive enumeration lives behind portable quickthorn-platform traits
`quickthorn-platform` SHALL expose drive and mount enumeration behind a portable trait returning, for each entry, a mount root path, a display label, and a volume kind. Volume kind SHALL distinguish at least **system**, **local**, and **network** OS mounts. All `#[cfg(target_os)]` code for this behavior MUST live in `quickthorn-platform`; no other crate may branch on the target OS to enumerate drives.

#### Scenario: Enumeration returns the mount roots
- **WHEN** drive enumeration runs on the host
- **THEN** it returns at least one entry whose mount root exists and is listable

#### Scenario: No target-os branching outside quickthorn-platform
- **WHEN** the workspace is checked for `cfg(target_os)` usage
- **THEN** drive enumeration branches appear only in `quickthorn-platform`

#### Scenario: Network mounts are classified
- **WHEN** the OS exposes a network filesystem mount (e.g. NFS/CIFS on Linux, mapped/UNC on Windows) that the probe includes
- **THEN** that entry’s volume kind is network

### Requirement: Enumeration results are cached and explicitly refreshable
Drive enumeration SHALL be cached rather than recomputed per call, and SHALL expose an explicit refresh. Shared handles to one cache MUST publish one common snapshot. A potentially blocking native probe MUST NOT hold the snapshot lock used by cache-only readers, and concurrent first reads MUST share one underlying probe. This replaces the previous behavior where the Windows path probed `A:` through `Z:` with a filesystem existence check on **every** call, and prevents background startup hydration from blocking pane-chrome reads.

#### Scenario: Repeated reads do not re-probe
- **WHEN** drive enumeration is read repeatedly without an explicit refresh
- **THEN** the underlying per-drive probing runs once, not once per read

#### Scenario: Refresh observes a change
- **WHEN** the drive set changes and an explicit refresh is requested
- **THEN** the newly available mount root appears in the enumeration

#### Scenario: Cache-only read stays immediate during a probe
- **WHEN** one shared cache handle is blocked inside its first native probe and another handle performs a cache-only read
- **THEN** the cache-only read returns the current empty snapshot state without waiting for the native probe

#### Scenario: Concurrent first reads share work
- **WHEN** two shared cache handles request an uncached ordinary read concurrently
- **THEN** both receive the published snapshot from exactly one underlying native probe

### Requirement: Enumeration failures degrade rather than panic
A failure to enumerate a single drive or mount MUST NOT panic and MUST NOT discard the entries that did enumerate successfully.

#### Scenario: One unreadable drive does not lose the rest
- **WHEN** one candidate mount cannot be queried
- **THEN** enumeration returns the remaining entries and reports the failure as a typed error rather than panicking

### Requirement: Multi-mount enumeration on each OS
Native drive probes SHALL enumerate more than a single trivial root where the OS provides a mount table: Linux via `/proc/mounts` with pseudo-filesystems filtered out; macOS via the platform mount list / volumes; Windows via drive letters plus mapped or UNC network roots. Pseudo or ephemeral filesystems (e.g. proc, sysfs, tmpfs on Linux) MUST NOT appear as ordinary local locations.

Ephemeral FUSE mounts that exist to serve a single application rather than to be browsed SHALL likewise be excluded — specifically the desktop document portal (`fuse.portal`) and self-mounting application bundles (`fuse.squashfuse`, `fuse.dwarfs`, and AppImage-generated `fuse.<bundle>.AppImage` filesystem types). These are not user-meaningful storage and offering them as drives is noise.

#### Scenario: Linux fixture lists a real and a network mount
- **WHEN** the Linux mounts parser is fed a fixture containing an ext4 mount and an nfs mount (and proc/sysfs lines)
- **THEN** the snapshot includes the ext4 and nfs roots, classifies nfs as network, and omits proc/sysfs

#### Scenario: Windows network root is network-kind
- **WHEN** the Windows probe includes a mapped or UNC network path
- **THEN** that entry is classified as network

#### Scenario: Portal and application-bundle mounts are omitted
- **WHEN** the Linux mounts parser is fed a fixture containing `fuse.portal`, `fuse.squashfuse`, and AppImage-generated FUSE mounts alongside a real ext4 mount
- **THEN** the snapshot includes only the ext4 root

### Requirement: CLI can filter enumerated drives by kind
`quickthorn-cli drives` SHALL accept an optional `--kind` filter
(`system` | `local` | `network`) that prints only matching entries. An
optional `--require-network` flag SHALL exit non-zero when no network entries
remain after filtering (implies network filter when used alone).

#### Scenario: Kind filter narrows output
- **WHEN** `quickthorn-cli drives --kind network` runs against a probe that has
  system, local, and network roots
- **THEN** only network roots appear on stdout

#### Scenario: Require-network fails closed when empty
- **WHEN** `--require-network` is set and no network volumes are present
- **THEN** exit status is non-zero and stderr explains that no network mounts
  were found

### Requirement: Drive entries expose optional native capacity

Each successfully enumerated OS drive or mount SHALL carry optional raw `total_bytes` and `available_bytes`. Unix probes MUST obtain current-caller availability from `statvfs`; Windows probes MUST use the native disk-free-space API. Both values MUST be present together or absent together, and capacity probing MUST follow the existing drive-cache read/refresh lifecycle rather than polling independently.

#### Scenario: Native probe reports known capacity
- **WHEN** a capacity query succeeds for an enumerated drive
- **THEN** its entry contains total bytes and bytes available to the current caller

#### Scenario: Repeated reads reuse capacity
- **WHEN** the same drive cache is read repeatedly without refresh
- **THEN** neither enumeration nor capacity is queried again

#### Scenario: Refresh replaces capacity
- **WHEN** an explicit drive refresh observes changed available bytes
- **THEN** the refreshed entry contains the new value

### Requirement: Capacity failures preserve usable drives

A capacity-query failure MUST NOT remove an otherwise successfully enumerated and listable drive. The entry SHALL remain with both capacity fields absent, and the snapshot SHALL contain a typed per-drive capacity error. A sibling failure MUST NOT clear capacity values from successful entries.

#### Scenario: One space query fails
- **WHEN** two drives enumerate and one capacity query fails
- **THEN** both drives remain, the successful drive has capacity, and the failed drive has unknown capacity plus one typed error

### Requirement: CLI presents drive capacity

`quickthorn-cli drives` SHALL print each matching root with a stable human-readable capacity suffix. Known capacity SHALL state available space and total space; unknown capacity SHALL be explicit. Existing kind and require-network filtering MUST still select the same entries.

#### Scenario: Known fixture capacity is visible
- **WHEN** `quickthorn-cli drives` runs against a fixture entry with known total and available bytes
- **THEN** stdout includes that root and an `available free of total` capacity description

#### Scenario: Missing fixture capacity is honest
- **WHEN** a fixture entry omits capacity fields
- **THEN** stdout includes that root and says its space is unknown

### Requirement: Cached drive inspection preserves unavailable network mounts
The cached drive inspection SHALL retain a network entry with unknown capacity and the
typed per-drive unavailability error when the OS enumerates a network mount but the
existing metadata/read-directory inspection deterministically cannot access its root.
A successful inspection SHALL be a cached reachable fact. A
failure whose meaning is inconclusive SHALL remain Unknown rather than being called
offline. No caller reading the cache SHALL repeat the filesystem probe.

#### Scenario: Disconnected mapped drive remains visible
- **WHEN** native enumeration identifies a network root and its access inspection returns a deterministic unavailable error
- **THEN** the snapshot contains that network entry with no capacity and the matching typed error

#### Scenario: Healthy network drive is cached reachable
- **WHEN** metadata and directory inspection succeed for an enumerated network root
- **THEN** the cached entry supplies a reachable fact and repeated cache reads perform no new inspection

#### Scenario: Sibling failure does not poison healthy network drive
- **WHEN** one network root is unavailable and another is reachable in the same probe
- **THEN** both entries remain, only the failed root carries the unavailability fact, and the successful root keeps its capacity when known

### Requirement: GVfs SMB shares carry a human label
A GVfs SMB share directory is named by the mount protocol, not by a person — Cinnamon mounts `smb://host/share` as a directory literally called `smb-share:server=<host>,share=<name>`. A drive entry for such a share SHALL carry a human-readable label derived from that name's own `server=` and `share=` fields, not the raw directory name.

The label SHALL name the share first and the server second, since the share is what the user chose and the server is the qualifier. A trailing dot on an mDNS-style hostname SHALL be removed. When the name cannot be parsed, the entry SHALL fall back to the raw directory name rather than being dropped — an ugly label is better than a missing drive.

#### Scenario: Share name and server become the label
- **WHEN** a GVfs mount directory named `smb-share:server=atheneum.local.,share=storage` is enumerated
- **THEN** its drive entry's label names the share `storage` and the server `atheneum.local`, and contains neither `smb-share:` nor `server=` nor `share=`

#### Scenario: Unparseable mount name falls back rather than disappearing
- **WHEN** a directory under the GVfs root begins with `smb-share:` but carries no recognisable `share=` field
- **THEN** the entry is still enumerated, labelled with the raw directory name

#### Scenario: The mount root is unchanged
- **WHEN** a GVfs SMB share entry is produced with a parsed label
- **THEN** its `root` is still the actual mount path, so navigation and Location identity are unaffected by the label

### Requirement: Drive entries carry a cached removable-media classification
Each enumerated drive entry SHALL report media as `fixed`, `removable` or `unknown`. The value SHALL be determined inside the existing cached native probe, and reading it SHALL perform no filesystem or device I/O. The classification SHALL come from these sources:

- **Windows:** removable and optical drive types SHALL be `removable`. A fixed-type drive SHALL be `removable` when the storage property query reports a USB, SD or MMC bus, and otherwise `fixed`, including when that query fails.
- **Linux:** a mount SHALL be `removable` when its backing block device, or that device's parent disk, reports the kernel removable flag or sits on a USB bus, or when the mount point is under `/media/` or `/run/media/`. It SHALL be `fixed` when the flag reads 0 on a non-USB bus.
- **macOS:** a local mount under `/Volumes/` that is not the boot volume SHALL be `removable`, and other local mounts `fixed`.

Network-kind entries, and local entries that no source can classify, SHALL report `unknown`. A classification failure SHALL NOT drop the entry or fail enumeration. The pure classifiers SHALL be fixture-testable on every OS. `quickthorn-cli drives` SHALL print the media value for each entry.

#### Scenario: Windows removable and USB drives are removable
- **WHEN** the Windows classifier is fed a removable-type drive, an optical drive, and a fixed drive whose bus is USB
- **THEN** all three report `removable`, and a fixed SATA drive reports `fixed`

#### Scenario: Linux fixture classifies media
- **WHEN** the Linux classifier is fed an ext4 root on a non-removable disk, a vfat mount under `/run/media/user/STICK` and an nfs mount
- **THEN** they report `fixed`, `removable` and `unknown` respectively

#### Scenario: Reading media does not probe
- **WHEN** the classification is read repeatedly from a cached snapshot
- **THEN** no additional native probe runs until an explicit refresh

#### Scenario: Classification failure keeps the drive
- **WHEN** the Windows bus query fails for a fixed-type drive, or the removable flag cannot be read for a Linux mount outside `/media/` and `/run/media/`
- **THEN** the drive is still enumerated with its kind and capacity, and reports `fixed` on Windows and `unknown` on Linux
