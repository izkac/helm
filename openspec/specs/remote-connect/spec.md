# remote-connect Specification

## Purpose
Define how Quickthorn authenticates and mounts remote locations, reports connection attempts and restores saved remote tabs across sessions.

## Requirements

### Requirement: Connect mounts an SFTP Location
Quickthorn SHALL support connecting to an SFTP endpoint (host, port, user, auth material,
optional remote start path) such that a `Location` is registered and an `SftpProvider`
is mounted on the workspace `MountTable` at that Location’s root. Disconnect MUST
unmount and remove or mark the Location inactive without affecting other mounts.

#### Scenario: Connect then list locations
- **WHEN** a successful SFTP connect completes
- **THEN** `locations.list` includes a remote Location for that connection

#### Scenario: Open navigates to remote root
- **WHEN** `locations.open` runs with the connected remote Location id
- **THEN** the target pane path is the remote Location root and listing uses the SFTP provider

#### Scenario: Disconnect removes mount
- **WHEN** disconnect runs for that Location
- **THEN** subsequent resolve/open of that root fails or no longer uses the SFTP mount

### Requirement: Headless product loop without internet
CI and `quickthorn-cli` MUST prove connect→open→list against a **fixture** SFTP server
(embedded or local test helper), not a public host.

#### Scenario: CLI e2e against fixture
- **WHEN** the e2e script starts a fixture SFTP server and runs connect + window query
- **THEN** remote fixture marker files appear in the pane listing and the run exits successfully

### Requirement: Shared connection handle with reconnect-with-backoff
Quickthorn SHALL own a reusable SFTP connection handle (used by `SftpProvider`) that
performs reconnect-with-backoff and re-authentication when the underlying SSH
session is classified as disconnected. Ordinary remote status errors (not found,
permission, already exists) MUST NOT trigger reconnect. Exhausting the backoff schedule MUST surface a typed I/O (or equivalent) failure to the caller. The existing handle SHALL remain the sole owner of retry scheduling and expose bounded observations containing attempt ID, generation, retry stage and next retry when known. Stop retrying SHALL address that attempt, cancel its pending retry, including a connect that is already running, and settle affected waiters with typed outcomes. A connect or reconnect to a server that stops answering MUST fail after a bounded time instead of waiting forever. UI and job observers MUST NOT start competing retry loops. Ordinary job Cancel remains job-scoped; stopping a shared connection retry SHALL disclose all affected jobs.

#### Scenario: Reconnect after session drop
- **WHEN** the active SFTP session is dropped and a subsequent provider operation needs the session
- **THEN** the handle reconnects (within the backoff policy), re-authenticates with the same connect options, and the operation proceeds on the new session

#### Scenario: Non-disconnect errors do not reconnect
- **WHEN** a remote operation fails with a non-disconnect status (e.g. path not found)
- **THEN** the handle does not attempt reconnect and the typed error is returned

#### Scenario: Stop a shared retry
- **WHEN** two provider operations wait on one retry and the user stops its attempt ID
- **THEN** no subsequent scheduled retry starts for that attempt, both waiters settle with typed outcomes and a stale generation cannot publish success or navigation

#### Scenario: Server accepts the connection and stays silent
- **WHEN** a server accepts the connection but never answers the SSH greeting or the sign-in
- **THEN** the connect fails with an error that says the server did not answer, and Stop during a reconnect releases every waiter without waiting for that limit

### Requirement: Fixture can disconnect active clients
The embedded SFTP fixture SHALL expose a way to disconnect currently connected
clients without shutting down the accept loop, so tests can force a reconnect
against the same fixture endpoint.

#### Scenario: Disconnect then accept again
- **WHEN** a test connects a provider, calls the fixture disconnect API, then performs another authenticated operation after reconnect
- **THEN** the second operation succeeds against the same fixture host/port

### Requirement: Mid-transfer product loop survives disconnect
Headless product loop MUST prove that a dual-pane `file.copy` involving SFTP
completes with matching bytes when the fixture disconnects mid-transfer and the
connection handle reconnects.

#### Scenario: CLI e2e mid-copy disconnect
- **WHEN** the e2e script starts the fixture, connects, starts a copy large enough to be in flight, disconnects fixture clients, and waits for job completion
- **THEN** the destination content matches the source and the run exits successfully

### Requirement: Connect resolves password from keychain
`locations.connect` SHALL resolve the SFTP password in this order: (1) a
non-empty password supplied in connect arguments (including values merged from
`quickthorn-cli` flags/env for fixtures), (2) a lookup in the credential store for
account `username@host:port` under service `quickthorn.sftp`, (3) a typed credential
missing failure. Quickthorn MUST NOT read passwords from Quickthorn-owned config files.

#### Scenario: Explicit password wins
- **WHEN** connect is invoked with an explicit password and a different password
  exists in the credential store for the same account
- **THEN** authentication uses the explicit password

#### Scenario: Keychain used when password omitted
- **WHEN** connect is invoked without an explicit password and the credential
  store holds a password for that account
- **THEN** authentication uses the stored password and the connection succeeds
  against a reachable endpoint

#### Scenario: Missing password fails typed
- **WHEN** connect is invoked without an explicit password and the credential
  store has no entry for that account
- **THEN** connect fails with a typed credential-missing error without hanging

### Requirement: Optional store password after successful connect
Quickthorn SHALL write the password used for a successful authentication into the
credential store when connect arguments request `store_password` (or the
equivalent CLI/env flag). A failed connect MUST NOT store the password.

#### Scenario: Store on success
- **WHEN** connect succeeds with `store_password` set and an explicit password
- **THEN** a later connect without an explicit password retrieves that password
  from the credential store

#### Scenario: No store on auth failure
- **WHEN** connect fails authentication with `store_password` set
- **THEN** the credential store does not gain or overwrite an entry for that
  account from this attempt

### Requirement: Accept-new host key on connect
`locations.connect` SHALL support an `accept_new_host_key` flag (and matching
CLI/env). When set, an **unknown** server host key MUST be recorded into the
configured OpenSSH-format known_hosts file and the connection MAY proceed. A
**changed** host key MUST still be refused with a typed mismatch error.
`insecure_accept_any_host_key` remains fixture/e2e-only and MUST NOT be the
production default. Production and release builds MUST reject the flag on
`connections.attempt.begin` and on SFTP connect rather than honoring it.

#### Scenario: Accept-new records unknown key
- **WHEN** connect runs with `accept_new_host_key` against a server whose key is
  absent from the known_hosts path
- **THEN** the fingerprint is recorded in that known_hosts file and connect
  succeeds (given valid credentials)

#### Scenario: Mismatch refused even with accept-new
- **WHEN** the known_hosts entry for host:port exists but the server presents a
  different key and `accept_new_host_key` is set
- **THEN** connect fails with a typed host-key mismatch error and does not
  overwrite the recorded key

### Requirement: Nickname connect uses remote-connect mount path
Resolving a saved connection nickname and connecting MUST produce the same
mount outcomes as a successful `locations.connect` with equivalent host, port,
username, remote_root, and keychain-backed password — including Location
registration and MountTable mount. This requirement does not alter
reconnect-with-backoff or mid-transfer resume semantics for an already-mounted
session.

#### Scenario: Nickname connect equivalent to param connect
- **WHEN** a saved sftp nickname is connected successfully
- **THEN** the resulting remote Location is openable and listable under the
  same rules as a `locations.connect` mount

### Requirement: Connect carries one sign-in method
`connections.attempt.begin` and `locations.connect` SHALL accept `auth` (`password`, `key` or `agent`; default `password`) and `key_file`. `auth = key` without `key_file` MUST be refused before any network work. With `auth = key` the secret argument is the key's passphrase, resolved in this order: an explicit value, the credential store entry for that key file, no passphrase. When the key is encrypted and no passphrase is available, Quickthorn SHALL first verify that the host answers and its key is trusted, and only then report that credentials are required. `auth = agent` SHALL never read or ask for a secret. Begins that differ in method or key file MUST NOT share one worker.

#### Scenario: Key file connect through the product entry point
- **WHEN** `quickthorn-cli` connects with `auth = key` and an accepted key file
- **THEN** the SFTP location is listed and its folder can be read

#### Scenario: Agent connect through the product entry point
- **WHEN** `quickthorn-cli` connects with `auth = agent` while an agent holding an accepted key is reachable
- **THEN** the SFTP location is listed and its folder can be read

#### Scenario: Wrong host is reported before the passphrase is asked for
- **WHEN** connect names an encrypted key with no passphrase and the host does not answer
- **THEN** the failure is the connect failure, not a credentials-required prompt

#### Scenario: Passphrase is stored only on consent
- **WHEN** a key connect succeeds with an explicit passphrase and storage consent
- **THEN** the credential store holds the passphrase for that key file and no Quickthorn-owned file contains it

### Requirement: Remote connect supports FTP/FTPS and WebDAV through bounded attempts
`connections.attempt.begin` and `locations.connect` SHALL accept `ftp`, `ftps`, and `webdav` connections using the existing bounded, cancellable attempt lifecycle, coalescing keys, credential-resolution order (explicit → keychain → typed `CredentialsRequired`), and local-first reconnect-on-open behavior (`ADR-0114` / `ADR-0115`).

#### Scenario: Headless CLI connects and lists an FTPS and WebDAV location
- **WHEN** `quickthorn-cli` connects to the embedded FTPS or WebDAV fixture and lists its root
- **THEN** the remote location mounts cleanly and `quickthorn-cli` returns the expected directory entries
