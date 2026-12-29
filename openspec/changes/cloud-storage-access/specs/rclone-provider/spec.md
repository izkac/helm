## ADDED Requirements

### Requirement: Cloud remotes use an optional, user-installed rclone
Quickthorn SHALL reach cloud storage only through a user-installed `rclone` program, and only while the `cloud.rclone` setting is on (default off). While it is off, Quickthorn MUST NOT start, probe or locate rclone, and cloud connect requests SHALL fail with a typed `CloudDisabled` refusal that names the setting. While it is on, Quickthorn SHALL locate the program from `cloud.rclone_program` or `PATH`, read its version, and refuse versions below the documented minimum with a typed `RcloneTooOld { found, minimum }`. A missing program SHALL be a typed `RcloneMissing` refusal whose message says how to install rclone or set the program path. Quickthorn MUST NOT bundle, download or update rclone.

#### Scenario: Disabled cloud starts nothing
- **WHEN** `cloud.rclone` is off and a cloud connect is requested
- **THEN** the request fails with `CloudDisabled`, and the process supervisor records no child process launch

#### Scenario: Missing rclone is actionable
- **WHEN** `cloud.rclone` is on and no rclone program is found
- **THEN** `quickthorn-cli cloud status --json` reports `RcloneMissing` with a fix sentence, and local Locations keep working

#### Scenario: Old rclone is refused
- **WHEN** the located program reports a version below the minimum
- **THEN** connect fails with `RcloneTooOld` naming the found and minimum versions

### Requirement: The rclone bridge is private to Quickthorn
Quickthorn SHALL run at most one `rclone rcd` bridge per workspace, started lazily on the first cloud connect or for an auto-reconnecting saved `rclone` record. The bridge SHALL bind to the loopback interface and require a random per-session credential. Quickthorn SHALL pass the credential through the child's environment, never on its command line, and MUST NOT write it to any file or log. Quickthorn MUST NOT start the bridge with options that disable authentication, enable the web GUI or allow cross-origin access. Quickthorn SHALL call only an allowlist of remote-control methods. The allowlist MUST exclude every method that returns or changes rclone configuration secrets or runs arbitrary commands (`config/get`, `config/dump`, `config/create`, `config/update`, `core/command`, `options/set`). Quickthorn SHALL stop the bridge on workspace shutdown and SHALL supervise it so that it ends with Quickthorn where the platform allows. When the bridge dies, mounted cloud Locations SHALL become Unavailable and SHALL recover through reconnect with backoff.

#### Scenario: Session credential never leaves memory
- **WHEN** the bridge is started through the supervisor in a test
- **THEN** the recorded command line contains no credential, the environment carries it, and no Quickthorn-owned file or log line contains it

#### Scenario: Forbidden methods are never called
- **WHEN** a full connect, list, view, copy, rename and delete session runs against `FakeRclone`
- **THEN** every recorded call is on the allowlist and none returns configuration secrets

#### Scenario: Bridge death is recoverable
- **WHEN** `FakeRclone` simulates the bridge process exiting while a cloud Location is mounted
- **THEN** that Location reports Unavailable, local panes are unaffected, and a later reconnect mounts it again

### Requirement: Remotes come from the user's rclone configuration
Quickthorn SHALL list the remotes defined in the user's rclone configuration (the default file or `cloud.rclone_config`), each with its name and, only when rclone reports it without secrets, its backend type. Quickthorn MUST NOT read, parse or write the rclone configuration file itself. Quickthorn MUST NOT create or authorise remotes. When the configuration is encrypted and no password is available, listing and connecting SHALL fail with a typed `ConfigLocked` refusal that offers a password prompt.

#### Scenario: Remote list carries no secrets
- **WHEN** `quickthorn-cli cloud remotes --json` runs against a fake configuration whose remotes hold tokens
- **THEN** the output lists remote names (and types where available) and contains no token, key or password value

#### Scenario: Encrypted configuration asks for its password
- **WHEN** the configuration is encrypted and neither an explicit password nor a stored one exists
- **THEN** the request fails with `ConfigLocked` and no remote is mounted

### Requirement: Cloud listings cost one request per folder
Listing a cloud folder SHALL issue exactly one non-recursive list request to the bridge. It SHALL use options under which rclone does not need a per-object metadata request for each entry. Quickthorn SHALL parse the response incrementally into the listing stream. Folders that exist only as name prefixes SHALL be listed as directories with an unknown modification time. Listing MUST NOT issue per-entry stat, read or hash requests.

#### Scenario: Large folder is one request
- **WHEN** a pane lists a `FakeRclone` folder with 10,000 objects
- **THEN** the fake records one list call and no stat, read or hash calls, and the listing window returns rows before the whole response is parsed

#### Scenario: Prefix folders have no invented date
- **WHEN** an S3-like profile lists a prefix that has no folder object
- **THEN** it appears as a directory whose modification time is unknown rather than zero

### Requirement: Each cloud remote declares a capability matrix
On connect, Quickthorn SHALL read rclone's feature description of the remote once and derive the mount's `Capabilities` and a cloud capability matrix. The matrix SHALL include server-side file rename, directory rename, same-remote copy, real empty folders, case-insensitive names, modification-time precision and hash types. Every flag SHALL be an obligation that passes the shared conformance suite for that profile. `atomic_publish` and `watch` SHALL be reported false for every cloud remote in this change. Where server-side move is missing but server-side copy exists, a file rename SHALL be performed as a server-side copy followed by a delete and reported as non-atomic. It MUST never be performed by downloading and uploading. Mutation proofs SHALL be reported unsupported, so destructive inverses are unavailable.

#### Scenario: Drive-like remote renames folders server-side
- **WHEN** a Drive-like profile reporting move, directory move and empty folders is mounted
- **THEN** its capabilities report rename and mkdir, and renaming a folder issues one server-side move with no read or write calls

#### Scenario: S3-like remote is honest about folders
- **WHEN** an S3-like profile without empty folders or directory move is mounted and the user creates a folder or renames a folder
- **THEN** mkdir fails with `EmptyFoldersUnsupported` and folder rename fails with `DirectoryRenameUnsupported`, each with a plain-language fix

#### Scenario: File rename without server-side move
- **WHEN** a file is renamed on an S3-like profile that reports server-side copy but not move
- **THEN** Quickthorn performs a server-side copy and then a delete, reports the rename as non-atomic, and no bytes pass through Quickthorn

#### Scenario: The matrix is drivable headless
- **WHEN** `quickthorn-cli cloud info <location> --json` runs on a mounted remote
- **THEN** it returns the capability matrix fields with the same values core uses for that mount

### Requirement: Cloud failures are typed refusals with a fix
The rclone provider SHALL map bridge and backend failures to typed errors that never contain secret values. These SHALL include at least `AuthExpired { remote }`, whose fix names `rclone config reconnect <remote>:`, `RateLimited { retry_after }`, `RemoteNotFound`, `ReadOnlyRemote`, `AmbiguousName`, `EmptyFoldersUnsupported`, `DirectoryRenameUnsupported` and `BridgeStopped`. When a folder holds more than one object with the same name, listing SHALL show every object, and any mutation addressed by that name SHALL fail with `AmbiguousName` rather than act on one of them.

#### Scenario: Expired token is actionable
- **WHEN** `FakeRclone` answers a list call with a token-expired error for remote `work-drive`
- **THEN** the pane shows a failed listing with `AuthExpired` naming `work-drive` and the reconnect command, and no token text appears in the error

#### Scenario: Duplicate names are not guessed
- **WHEN** a Drive-like folder holds two objects named `report.pdf` and the user deletes `report.pdf`
- **THEN** the delete fails with `AmbiguousName` and both objects remain

### Requirement: Cloud reads and writes stream with bounded buffers
Reads from a cloud remote SHALL stream through the bridge and SHALL request byte ranges for reads at an offset. When the remote cannot serve a range, a read at an offset SHALL fail with a typed unsupported-seek error rather than download from the start. Writes SHALL stream to the bridge without buffering whole files. When an upload fails or is cancelled, Quickthorn SHALL delete the destination object only if this job created it.

#### Scenario: Viewer window uses a range
- **WHEN** the viewer requests a window 1 GiB into a 4 GiB cloud file
- **THEN** the fake records a ranged read starting at that offset and only bounded buffers are allocated

#### Scenario: Cancelled upload leaves no partial new object
- **WHEN** a copy to a cloud folder is cancelled mid-upload and the destination did not exist before
- **THEN** no object with the destination name remains and the job reports cancelled

### Requirement: Same-remote copy and move run server-side
When source and destination are on the same mounted remote and the matrix reports server-side copy or move, copy and move jobs SHALL use the bridge's server-side operations as cancellable asynchronous jobs, with no bytes passing through Quickthorn. All other transfers, including cloud-to-cloud between different remotes, SHALL use the operation engine's generic streaming path.

#### Scenario: Server-side copy moves no bytes through Quickthorn
- **WHEN** a 2 GiB file is copied between two folders of one Drive-like remote
- **THEN** the fake records one server-side copy job and zero read or upload calls, and the job reports completion

#### Scenario: Cancel stops the server-side job
- **WHEN** a server-side copy job is cancelled from the queue
- **THEN** Quickthorn stops the corresponding rclone job and reports the copy as cancelled

### Requirement: Cloud listings do not assume read-after-write consistency
Cloud mounts SHALL NOT offer watching. After Quickthorn's own mutations, the pane SHALL be reconciled from operation outcomes, and an entry missing from an immediate re-listing MUST NOT be reported as a failed operation. Manual refresh SHALL re-list from the remote.

#### Scenario: Lagging listing does not fail a copy
- **WHEN** a copy to a cloud folder completes and the fake's next listing omits the new object
- **THEN** the job is reported as succeeded and the pane shows the copied entry from the operation outcome

### Requirement: quickthorn-cli drives cloud remotes end to end
`quickthorn-cli` SHALL expose `cloud status`, `cloud remotes`, `cloud info`, connect and save for kind `rclone`, and the existing listing, view, find and copy commands on cloud Locations, all with `--json`. The headless product loop SHALL run against `FakeRclone` in every test run. Where an rclone program is available, it SHALL also run against a real bridge using rclone's in-memory backend.

#### Scenario: Fake product loop
- **WHEN** the CLI e2e connects a `FakeRclone` remote, lists it, copies a local file to it and views that file
- **THEN** the listing window shows the copied file with its size, and the viewer window returns its first bytes

#### Scenario: Real bridge product loop
- **WHEN** rclone is available and the e2e connects an in-memory remote through a real bridge
- **THEN** connect, list, upload, ranged view and delete succeed, and the bridge is stopped at the end
