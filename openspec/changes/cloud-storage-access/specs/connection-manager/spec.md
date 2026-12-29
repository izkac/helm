## MODIFIED Requirements

### Requirement: Saved connections persist non-secret fields
Quickthorn SHALL persist saved remote connections as structured TOML containing
stable opaque id, nickname, kind, host, optional port, optional username, optional remote_root,
optional share, optional remote, and optional auto_reconnect. Kind SHALL be `sftp`, `smb` or `rclone`.
SMB entries MUST include share and MUST NOT require username or port. rclone entries MUST include
remote (the rclone remote name without its trailing colon) and MUST NOT carry host, port, username or share. New writes SHALL carry a schema version; legacy records SHALL remain readable through migration. The store
MUST NOT contain passwords, tokens or other secrets. Default path SHALL be under the
platform data directory (`connections.toml`); loaders MUST accept an injectable
path for tests.

#### Scenario: Round-trip save and list
- **WHEN** a connection is saved with nickname, sftp kind, host, port, username,
  and auto_reconnect
- **THEN** a subsequent list returns the same non-secret fields and the on-disk
  TOML contains no password field

#### Scenario: SMB round-trip save and list
- **WHEN** a connection is saved with nickname, smb kind, host, share, and
  auto_reconnect
- **THEN** a subsequent list returns those fields, the TOML kind is `smb`, and
  the file contains no password field

#### Scenario: rclone round-trip save and list
- **WHEN** a connection is saved with nickname, rclone kind, remote `work-drive`,
  remote_root `/Projects`, and auto_reconnect
- **THEN** a subsequent list returns those fields, the TOML kind is `rclone`, and
  the file contains no host, password or token field

#### Scenario: Missing store is empty
- **WHEN** the connections file is absent
- **THEN** list returns an empty set and no error

#### Scenario: Malformed store fails loud
- **WHEN** the connections file is not valid TOML for the schema
- **THEN** load returns a typed error and does not silently ignore the file

### Requirement: Nickname uniquely identifies a saved connection
Stable opaque record IDs SHALL be the mutation identity. Nicknames SHALL remain unique within the store for legacy lookup. Legacy save with an existing nickname SHALL replace that entry's non-secret values (upsert) while retaining its ID. New create/update-by-ID commands SHALL reject nickname collisions; rename SHALL atomically change only the selected record's label. Delete by unknown nickname SHALL return a
typed not-found error. Supported kinds MUST be `sftp`, `smb` and `rclone`; unknown kinds
MUST fail at load or save. The downgrade limit that older builds refuse a store containing `rclone` records SHALL be documented beside the loader.

#### Scenario: Upsert by nickname
- **WHEN** save is called twice with the same nickname and different host
- **THEN** list shows a single entry with the latest host

#### Scenario: Delete removes entry
- **WHEN** delete runs for an existing nickname
- **THEN** list no longer includes that nickname

#### Scenario: Unknown kind rejected
- **WHEN** a store entry or save request uses a kind other than `sftp`, `smb` or `rclone`
- **THEN** the operation fails with a typed error

## ADDED Requirements

### Requirement: Saved rclone connections connect through the bridge
`connections.connect` for an `rclone` record SHALL mount its remote and optional root through the rclone bridge with the same outcome as a direct cloud connect, and SHALL label the mounted Location with the saved nickname. Auto-reconnect SHALL treat `rclone` records like SFTP records: they reconnect before their remote tabs publish live listings, and failures stay non-fatal with a bounded, secret-free report. When `cloud.rclone` is off, an auto-reconnecting `rclone` record SHALL be reported as skipped because cloud access is off, not as a connection failure.

#### Scenario: Saved remote reconnects on open
- **WHEN** the store holds an auto-reconnecting `rclone` record, cloud access is on, and `FakeRclone` serves the remote
- **THEN** after workspace open `locations.list` includes the cloud Location labelled with the nickname

#### Scenario: Disabled cloud skips reconnect
- **WHEN** the same store is opened with `cloud.rclone` off
- **THEN** no bridge starts and the reconnect report names the record as skipped because cloud access is off
