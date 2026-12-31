# folder-identity Specification

## Purpose
Lets Quickthorn recognize a local folder after it is renamed or moved on the same volume by recording and later resolving an operating-system file identity, with an honest per-platform support matrix and strict confinement to the volume the identity came from.

## Requirements

### Requirement: Local folder identity is captured only where the platform guarantees it
The platform layer SHALL capture a folder identity consisting of the platform, a volume key, an object key and, where the object key alone can be reused, a creation-time reuse guard. Capture SHALL occur only on explicit request and SHALL return either an identity or a typed unsupported reason. Supported configurations SHALL be:

- Windows: local NTFS and ReFS volumes that report open-by-file-ID support. The volume key is the volume serial number and the object key is the file ID.
- macOS: local volumes that report persistent object IDs, such as APFS and HFS+. The volume key is the volume UUID, the object key is the file ID, and the reuse guard is the creation time.
- Linux: local file systems that are not network, FUSE or overlay file systems, and that report a nonzero file-system ID and a birth time. The volume key is the file-system ID, the object key is the inode, and the reuse guard is the birth time.

Every other configuration SHALL report a typed reason and SHALL NOT record a weaker identity: an unsupported file system type (for example FAT32 or exFAT), a network volume, a missing birth time, a target that is not a folder, access denied, or a non-local route.

#### Scenario: NTFS folder yields an identity
- **WHEN** identity is captured for a folder on a local NTFS volume
- **THEN** the result contains the Windows platform tag, that volume's serial and the folder's file ID

#### Scenario: FAT-family volume is declared unsupported
- **WHEN** identity is captured for a folder on a FAT32 or exFAT volume
- **THEN** capture returns the unsupported-file-system reason and no identity

#### Scenario: Linux file system without birth time is declared unsupported
- **WHEN** identity is captured on a Linux file system that does not report birth time
- **THEN** capture returns the no-reuse-guard reason instead of recording an inode alone

#### Scenario: Network mount is declared unsupported
- **WHEN** identity is captured for a folder on an SMB, NFS or other network mount
- **THEN** capture returns the network-volume reason and no identity

### Requirement: Identity resolution never leaves the recorded volume
Resolution SHALL start only from the nearest existing ancestor of the recorded path. It SHALL proceed only when that ancestor's current volume key equals the recorded volume key and the platform tag matches. Resolution SHALL NOT search other drives, drive letters or mount points for the volume. A candidate SHALL be accepted only when it is a folder on the same volume and a fresh capture, made by opening the candidate path, matches the recorded identity including the reuse guard. A different volume at the recorded location, a missing volume, a foreign platform tag or a failed verification SHALL yield a typed no-candidate result.

#### Scenario: Another disk at the same drive letter is never followed
- **WHEN** the recorded volume is replaced at the same drive letter or mount point by a volume with a different key
- **THEN** resolution returns the volume-mismatch result and offers no candidate

#### Scenario: Removed volume is reported as unavailable
- **WHEN** no ancestor of the recorded path exists because its volume is not mounted
- **THEN** resolution returns volume unavailable without probing other volumes

#### Scenario: Candidate replaced before verification
- **WHEN** the folder found by identity is replaced between lookup and verification
- **THEN** verification fails and no candidate is returned

### Requirement: Per-platform resolution reach is explicit and bounded
On Windows and macOS, resolution SHALL find a matching folder anywhere on the recorded volume by open-by-identity, with no directory traversal. Linux offers no unprivileged way to open by identity, and Quickthorn SHALL NOT request elevated capabilities. On Linux, resolution SHALL therefore be a bounded search: it SHALL ascend at most 3 missing path levels to find the start folder, search at most 3 levels below it, examine at most 10,000 directory entries, and stop after 500 ms. It SHALL NOT follow symbolic links or cross into another mount. When a bound stops a Linux search before a match is found, the result SHALL say that coverage was limited.

#### Scenario: Windows move into another subtree is found
- **WHEN** a favorite folder on an NTFS volume is moved into an unrelated folder elsewhere on the same volume
- **THEN** resolution returns the folder's new path after verification

#### Scenario: Linux rename in place is found
- **WHEN** a favorite folder on a supported Linux file system is renamed within its parent
- **THEN** the bounded search returns the renamed folder

#### Scenario: A running container does not stop the Linux search
- **WHEN** a folder is renamed while a namespace is mounted elsewhere, as Docker does for each running container
- **THEN** resolution ignores that mount, which holds no folders, and finds the renamed folder

#### Scenario: Linux distant move reports limited coverage
- **WHEN** a Linux favorite folder is moved outside the search bounds
- **THEN** resolution returns not found with limited coverage, rather than an unqualified "folder deleted"

### Requirement: Trash, internal and ambiguous candidates are never offered
A candidate inside the operating system trash or Recycle Bin SHALL yield a typed in-trash result without offering relocation. A candidate inside Quickthorn's own staging, quarantine or undo-backup areas SHALL yield the same in-trash result. When more than one distinct path matches the identity, resolution SHALL return an ambiguous result and SHALL NOT choose one.

#### Scenario: Folder deleted to the Recycle Bin
- **WHEN** a favorite folder was deleted to the Recycle Bin or Trash and its identity is resolved
- **THEN** the result reports that the folder is in the trash and no relocation candidate is offered

#### Scenario: Two matching paths are ambiguous
- **WHEN** a Linux search observes the recorded identity at two distinct paths
- **THEN** resolution returns ambiguous and offers neither path

### Requirement: Identity work is explicit, bounded and cancellable
Identity capture and resolution SHALL run only for saving a local favorite, a successful favorite open, an explicit open of a missing favorite, or confirmation of a relocation. They SHALL NOT run for opening the picker, searching, paging, pick-only resolution, startup, store refresh or any background schedule. Each workspace SHALL run at most one resolution at a time. A resolution SHALL stop after 2 seconds on Windows and macOS, and within the Linux search bounds. A newer activation SHALL cancel the pending resolution. No identity work SHALL hold the workspace critical lock. A timed-out or cancelled resolution SHALL return a typed result and leave every pane unchanged.

#### Scenario: Picker and search do no identity work
- **WHEN** the favorites picker opens and the user searches and pages through 1,000 favorites
- **THEN** a counting platform double observes zero identity captures and zero resolutions

#### Scenario: Slow volume times out
- **WHEN** resolution on a spun-down or unresponsive volume exceeds its deadline
- **THEN** it returns the typed timeout result, the pane and the favorite are unchanged, and other workspace commands were never blocked
