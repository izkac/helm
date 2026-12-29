## MODIFIED Requirements

### Requirement: Metadata carries file type and hidden flag
`Metadata` SHALL expose a `FileType` distinguishing `File`, `Dir`, and `Symlink` (with optional target kind, representing broken links), plus `size`, `mtime`, `is_hidden`, and `availability`. `availability` SHALL be one of `Ordinary` (default; no placeholder evidence), `OnlineOnly` (content is not stored locally and reading it would download it) or `AlwaysKept` (a sync-folder file pinned to stay on the device). Providers SHALL take availability only from data their enumeration already returns and SHALL report `Ordinary` when they have no such data.

#### Scenario: Symlink type representable
- **WHEN** a provider yields a symlink entry whose target is missing
- **THEN** the metadata's file type is `Symlink` with no target kind

#### Scenario: Availability defaults to ordinary
- **WHEN** a provider without placeholder support yields an entry
- **THEN** its metadata availability is `Ordinary`

#### Scenario: Fake provider scripts availability
- **WHEN** a `FakeVfs` entry is built as online-only
- **THEN** listing and metadata calls report `OnlineOnly` for that entry

### Requirement: Provider identity resolves with the serving mount
`quickthorn_vfs::ProviderKind` SHALL be `#[non_exhaustive]` with `Unknown`, `Local`, `Sftp`, `Archive`, `Virtual`, and `Cloud`. `VfsProvider::kind()` SHALL have a source-compatible `Unknown` default; production Local/SFTP/archive/rclone providers and Fake SHALL override it, with Fake reporting `Virtual` and the rclone provider reporting `Cloud`. MountTable SHALL resolve kind with the same longest segment-prefix rule used to resolve the serving provider.

#### Scenario: Longest mount determines provider kind
- **WHEN** overlapping mounts cover a logical path
- **THEN** provider identity comes from the longest matching mount rather than registration order or frontend path inspection

#### Scenario: Unclassified provider remains representable
- **WHEN** a provider does not override the default identity method
- **THEN** its kind is `Unknown`, while Fake explicitly reports `Virtual`

#### Scenario: Cloud mounts report Cloud
- **WHEN** a path below a mounted rclone remote is resolved
- **THEN** its provider kind is `Cloud`
