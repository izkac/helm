# connection-manager Specification

## Purpose
Saved remote connections (nickname + non-secret connect params) persisted as TOML under the platform data dir; CLI/core list/save/delete/connect-by-nickname and optional auto-reconnect on workspace open; secrets stay in the OS keychain.

## Requirements

### Requirement: Saved connections persist non-secret fields
Quickthorn SHALL persist saved remote connections as structured TOML containing
stable opaque id, nickname, kind, host, optional port, optional username, optional remote_root,
optional share, and optional auto_reconnect. Kind SHALL be `sftp` or `smb`.
SMB entries MUST include share and MUST NOT require username or port. New writes SHALL carry a schema version; legacy records SHALL remain readable through migration. The store
MUST NOT contain passwords or other secrets. Default path SHALL be under the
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

#### Scenario: Missing store is empty
- **WHEN** the connections file is absent
- **THEN** list returns an empty set and no error

#### Scenario: Malformed store fails loud
- **WHEN** the connections file is not valid TOML for the schema
- **THEN** load returns a typed error and does not silently ignore the file

### Requirement: Nickname uniquely identifies a saved connection
Stable opaque record IDs SHALL be the mutation identity. Nicknames SHALL remain unique within the store for legacy lookup. Legacy save with an existing nickname SHALL replace that entry's non-secret values (upsert) while retaining its ID. New create/update-by-ID commands SHALL reject nickname collisions; rename SHALL atomically change only the selected record's label. Delete by unknown nickname SHALL return a
typed not-found error. Supported kinds MUST be `sftp` and `smb`; unknown kinds
MUST fail at load or save.

#### Scenario: Upsert by nickname
- **WHEN** save is called twice with the same nickname and different host
- **THEN** list shows a single entry with the latest host

#### Scenario: Delete removes entry
- **WHEN** delete runs for an existing nickname
- **THEN** list no longer includes that nickname

#### Scenario: Unknown kind rejected
- **WHEN** a store entry or save request uses a kind other than `sftp` or `smb`
- **THEN** the operation fails with a typed error

### Requirement: Connect by nickname mounts via existing SFTP path
`connections.connect` SHALL resolve a nickname to saved params. For `sftp` it
SHALL mount an SFTP Location using the same connect semantics as
`locations.connect` (including keychain password resolution). For `smb` it
SHALL run the Open sequence for the saved host/share. On Linux desktop that
sequence SHALL use the GUI GIO/GTK mount opener. Password MUST NOT be read
from the connections store. SMB connect MUST NOT send a password argument.

#### Scenario: Connect mounts remote Location
- **WHEN** a saved sftp connection exists and keychain (or test store) has the
  password
- **THEN** `connections.connect` with that nickname results in
  `locations.list` including a remote Location for that host/user

#### Scenario: SMB connect opens a matching network Location
- **WHEN** a saved smb connection exists and a matching network Location is
  listed after the Open sequence
- **THEN** `connections.connect` with that nickname results in that Location
  being listed as connected and, when a pane is supplied, opened in that pane

#### Scenario: Unknown nickname fails
- **WHEN** connect is requested for a nickname not in the store
- **THEN** a typed not-found error is returned and no mount is created

### Requirement: Auto-reconnect on workspace open
The workspace SHALL attempt to connect each saved entry with
`auto_reconnect = true` when a connections store is configured and
auto-reconnect is not disabled. Silent SFTP attempts SHALL run before publishing live listings for their matching remote session tabs, while local and catalogue tabs restore without waiting. Attempts requiring human credentials or trust SHALL stop in an actionable state without a startup modal. SMB attempts SHALL use the short wait bound
without a credential dialog and without navigating a pane, including
skip-if-listed and Location-wins after a failed child. Failures
MUST NOT prevent the workspace from opening; successes MUST register
Locations as for an explicit connect, and failures MUST remain available to
the caller as a bounded, secret-free report.

#### Scenario: Flagged entries connect on open
- **WHEN** the store has one auto_reconnect entry with reachable fixture
  credentials and workspace opens with auto-reconnect enabled
- **THEN** `locations.list` includes that remote Location without an explicit
  connect command

#### Scenario: Flagged SMB remounts on open without a login window
- **WHEN** the store has one auto_reconnect SMB entry and workspace opens
- **THEN** Quickthorn does not show a GTK/GVfs login dialog for that remount; a
  matching Location listed after the short wait is recorded as connected

#### Scenario: Already-mounted SMB remount is not a reconnect failure
- **WHEN** auto-reconnect invokes the silent mount argv and GVfs reports the
  location is already mounted
- **THEN** that nickname is recorded as connected when a matching network
  Location is listed, including a Linux GVfs `smb-share:` path, and MUST NOT
  appear as a reconnect failure

#### Scenario: Flagged SMB remounts on open
- **WHEN** the store has one auto_reconnect SMB entry and a matching network
  Location can be listed after the mount argv
- **THEN** that nickname is recorded as connected in the auto-reconnect report
  without an explicit connect command

#### Scenario: Reconnect precedes session tab restore
- **WHEN** a session contains a tab below the mount root of a reachable flagged SFTP connection
- **THEN** local tabs become usable independently, the connection reconnects before its live remote listing is published, and that tab opens its saved remote path through the SFTP provider

#### Scenario: Opt-out skips auto-reconnect
- **WHEN** workspace opens with auto-reconnect disabled
- **THEN** no saved connections are connected solely due to open

#### Scenario: Failed reconnect stays visible and non-fatal
- **WHEN** a flagged saved connection cannot authenticate or connect during workspace open
- **THEN** local tabs remain usable, affected known remote tabs retain Unavailable routes, and the caller receives a bounded report naming the saved nickname and reason without any credential value

### Requirement: Headless CLI manages saved connections
`quickthorn-cli` SHALL expose list, save, delete, and connect-by-nickname for the
connections store, including `kind=smb` with `--share`, and MUST prove the
product loop against a fixture SFTP server without a public network host and
against a fake opener plus drives fixture for SMB.

#### Scenario: CLI CRUD and connect e2e
- **WHEN** the e2e script saves a connection, lists it, connects by nickname
  against the fixture, and deletes it
- **THEN** list/connect/delete domain effects match and the script exits
  successfully

#### Scenario: CLI SMB save and connect
- **WHEN** the operator saves an smb connection and connects it against a fake
  opener whose matching network Location is listed
- **THEN** list shows `kind=smb` and connect leaves that Location listed

### Requirement: Saved SMB state refers to its exact share
The saved connection query SHALL report connected state and mounted Location id only for that saved entry's exact canonical SMB endpoint. Saving and disconnecting SHALL remain independent: disconnect retains the saved record and deleting a shortcut does not implicitly unmount.

#### Scenario: A sibling mount does not connect a saved entry
- **WHEN** Public is saved and only Storage is mounted on the same server
- **THEN** Public reports disconnected and remains connectable

#### Scenario: Retained shortcut after disconnect
- **WHEN** a saved SMB share disconnects successfully
- **THEN** its saved fields remain available for an explicit reconnect

### Requirement: Saved record migration rename and forgetting preserve independent state
Legacy saved records SHALL migrate atomically to stable IDs preserving names, SMB/SFTP endpoint fields, startup flags and credential account keys. The first successful conversion SHALL retain a backup; malformed/unknown schemas or duplicate IDs SHALL fail visibly without overwriting. Rename SHALL retain ID/mount/keychain identity. Forget SHALL remove only the addressed record and startup preference, retaining credentials and live mounts. Example schemas and downgrade limits SHALL be documented beside the loader.

#### Scenario: Rename then restart
- **WHEN** a migrated SMB record is renamed and reloaded
- **THEN** its ID, endpoint/startup choice and active mount identity remain unchanged

#### Scenario: Aliases
- **WHEN** two differently named records point to the same endpoint
- **THEN** forgetting one keeps the other and the mount

#### Scenario: Migration write fails
- **WHEN** storage fails before atomic replacement
- **THEN** the original legacy records remain recoverable and no partial store is installed

### Requirement: Saved connections remember the sign-in method
A saved SFTP connection SHALL record its sign-in method and, for a key, the key file path. A record with neither is a password record, so existing stores read unchanged. A passphrase MUST NOT appear in the store. Connecting a saved record SHALL use its recorded method. The key file path is machine-local and MUST NOT be written to a favorites export.

#### Scenario: Saved key connection reconnects
- **WHEN** a record saved with `auth = key` and a key file is connected by nickname
- **THEN** it signs in with that key and asks for no password

#### Scenario: Old store reads as password
- **WHEN** a store written before this change is listed
- **THEN** every SFTP record reports the password method

### Requirement: Connection Manager stores FTP/FTPS and WebDAV records without plaintext secrets
`connections.toml` SHALL support saved connection records for protocols `ftp`, `ftps` (with `tls_mode`), and `webdav` (with `base_url` / scheme and path) using stable record IDs. Passwords and bearer tokens MUST NEVER be written to `connections.toml` and SHALL live solely in the OS credential store under `quickthorn.ftp` / `quickthorn.webdav` on explicit user consent. Older `connections.toml` files without these protocols SHALL continue loading unchanged.

#### Scenario: Saved FTPS and WebDAV connections round-trip without writing secrets
- **WHEN** an FTPS connection and a WebDAV connection are saved with `store_secret = true`
- **THEN** `connections.toml` records host, port, username, protocol, and TLS/path metadata while passwords exist only in the credential store
