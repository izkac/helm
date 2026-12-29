# sftp-provider Specification

## Purpose
TBD - created by archiving change phase-5-sftp-provider. Update Purpose after archive.

## Requirements

### Requirement: SFTP provider implements browse VFS surface
`quickthorn-vfs` SHALL provide an `SftpProvider` implementing `VfsProvider` over SFTP
(`russh` / `russh-sftp`). It MUST support `list`, `metadata`, `read`, `write`,
`mkdir`, `delete`, and `rename` against the connected remote. `watch` MUST be
reported false and `watch` calls MUST return `Unsupported`. When the provider
stages then renames into place, `atomic_publish` MUST be true; otherwise it MUST
be false and incomplete writes MUST NOT leave a complete file at the final name
on successful abandon semantics defined by `vfs-write`.

#### Scenario: List remote directory
- **WHEN** a connected `SftpProvider` lists a remote directory that contains files
- **THEN** the listing stream yields those entries with names and types

#### Scenario: Watch unsupported
- **WHEN** a caller invokes `watch` on `SftpProvider`
- **THEN** the call returns `Unsupported` and capabilities report `watch: false`

#### Scenario: Write creates remote content
- **WHEN** a caller writes bytes through `SftpProvider::write` and completes the handle
- **THEN** a subsequent `read` of that path yields those bytes

#### Scenario: Mkdir on remote
- **WHEN** a caller invokes `mkdir` on a non-existent remote path whose parent exists
- **THEN** the directory exists and a second `mkdir` on the same path fails

### Requirement: Sync API over async transport
`SftpProvider` SHALL expose the synchronous `VfsProvider` trait. Async SFTP I/O MUST
be driven inside the provider (e.g. dedicated runtime) so callers and
`ListingSession` remain unchanged.

#### Scenario: Open listing does not require async caller
- **WHEN** `ListingSession::open` uses an `SftpProvider` as the mount provider
- **THEN** listing proceeds through the existing sync session path

### Requirement: SFTP write-side operations map remote errors
`SftpProvider` write-side methods MUST map remote failures into typed
`VfsError` variants (NotFound, AlreadyExists, PermissionDenied, NotADirectory,
IsADirectory, Io, Unsupported) rather than panicking or returning opaque strings
only.

#### Scenario: Delete missing path
- **WHEN** `delete` targets a path that does not exist on the remote
- **THEN** the call returns `NotFound` (or the provider's documented equivalent
  typed error) without panicking

### Requirement: Transparent reconnect resumes read and write from offset
`SftpProvider` read handles MUST track the byte offset returned to the caller, and
write handles the byte offset the server has confirmed. A write handle MAY send
more before the server answers, and MUST keep the unconfirmed bytes (at most
8 MiB plus one chunk) until they are confirmed.
When a chunk I/O fails with a reconnectable disconnect, the provider MUST
reconnect via the shared connection handle, reopen the remote file (for writes:
the existing staging path), seek to the tracked offset, send any unconfirmed bytes
again, and continue the transfer without requiring Engine API changes. A write
MUST NOT be published, or read back for checking, before the server has confirmed
every byte. After successful reconnect and
resume, the completed write MUST still honour atomic publish (staging rename on
finish). `watch` MUST remain unsupported.

#### Scenario: Mid-write disconnect resumes staging
- **WHEN** a write handle has sent bytes to staging, the server has confirmed the first N of them, and the session drops before finish
- **THEN** a subsequent successful write path reconnects, resumes at offset N on the same staging file with the unconfirmed bytes, and finish publishes the full content at the destination

#### Scenario: Several requests are under way at once
- **WHEN** a large file is read or written over a healthy session
- **THEN** the provider asks for or sends further parts before the first answer arrives

#### Scenario: A link too slow for several requests
- **WHEN** a session has to be replaced although its link is still up
- **THEN** the next session keeps fewer requests under way, so each answer can arrive in time

#### Scenario: Mid-read disconnect resumes
- **WHEN** a read handle has already returned N bytes and the session drops
- **THEN** a subsequent read continues from offset N on a reopened file after reconnect

#### Scenario: Watch still unsupported
- **WHEN** a caller invokes `watch` on `SftpProvider`
- **THEN** the call returns `Unsupported` and capabilities report `watch: false`

### Requirement: Disconnect classification for SFTP I/O
SFTP chunk and session I/O MUST distinguish reconnectable disconnect failures
from ordinary I/O and remote status errors so reconnect is attempted only for
the former.

#### Scenario: Transport disconnect is reconnectable
- **WHEN** chunk I/O fails because the SSH/SFTP session was closed by the peer
- **THEN** the failure is classified as reconnectable and reconnect-with-backoff runs before surfacing an error to the Engine

#### Scenario: Exhausted backoff fails the operation
- **WHEN** reconnect attempts are exhausted without restoring a session
- **THEN** the read or write operation returns an I/O error and does not hang indefinitely

### Requirement: Host-key verify distinguishes unknown and mismatch
`SftpProvider` / the shared SFTP connection handle SHALL verify the server host
key against the configured OpenSSH-format known_hosts path (defaulting to the
user known_hosts when unset). An unknown key MUST surface a typed untrusted
error that includes a fingerprint suitable for display. A changed key (same
host/port, different key material) MUST surface a distinct typed mismatch error
that includes a fingerprint. When `insecure_accept_any_host_key` is true
(fixture only), verification MAY be skipped. Production and release builds
MUST reject the flag rather than skipping verification.

#### Scenario: Unknown key is untrusted with fingerprint
- **WHEN** connect verifies against an empty or non-matching known_hosts file
  and accept-new is not set
- **THEN** the call fails with `HostKeyUntrusted` (or equivalent) carrying host,
  port, and fingerprint

#### Scenario: Changed key is mismatch with fingerprint
- **WHEN** known_hosts already records a key for host:port and the server
  presents a different key
- **THEN** the call fails with `HostKeyMismatch` (or equivalent) carrying host,
  port, and fingerprint

#### Scenario: Matching known_hosts allows connect
- **WHEN** known_hosts contains the server’s current key for host:port
- **THEN** host-key verification succeeds and authentication proceeds

### Requirement: Accept-new learns unknown host keys
The provider SHALL append an unknown server host key to the configured
known_hosts path (creating the file if needed) via the OpenSSH-compatible
learn path when connect options set `accept_new_host_key`, then accept the
key for that connection. Passwords in connect options MUST remain redacted in
`Debug` output.

#### Scenario: Learn then reconnect without accept-new
- **WHEN** a first connect with `accept_new_host_key` records the key and a
  second connect uses the same known_hosts path without `accept_new_host_key`
- **THEN** the second connect’s host-key verification succeeds

### Requirement: SFTP authenticates with a key file or the SSH agent
The SFTP provider SHALL authenticate with exactly the method its connect options name: a password, a private key file with an optional passphrase, or the running SSH agent. The server's host key MUST be checked before any of them is used. A wrong passphrase and a key or agent identity the server refuses SHALL both surface as the typed authentication failure; a key file that cannot be read SHALL surface as invalid input naming the path. Reconnect SHALL reuse the same method.

#### Scenario: Key file signs in
- **WHEN** connect names a key file whose public key the server accepts
- **THEN** the connection succeeds without any password

#### Scenario: Encrypted key needs its passphrase
- **WHEN** connect names an encrypted key file with a wrong passphrase
- **THEN** connect fails with the typed authentication failure

#### Scenario: Agent signs in
- **WHEN** connect names the agent and the agent holds a key the server accepts
- **THEN** the connection succeeds and the private key never leaves the agent

#### Scenario: Agent holds no accepted key
- **WHEN** connect names the agent and the server accepts none of its keys
- **THEN** connect fails with the typed authentication failure

### Requirement: SFTP creates symbolic links and negotiated hard links
`SftpProvider` SHALL implement `create_link` for symbolic links through `SSH_FXP_SYMLINK`, storing the target text exactly as requested. It SHALL use the OpenSSH argument order when the server's SSH banner identifies OpenSSH, and the SFTP draft order otherwise. It SHALL advertise `create_symlink` only after that ordering is verified against a real OpenSSH server. It SHALL create hard links only through the `hardlink@openssh.com` extension, and SHALL advertise `create_hardlink` only for sessions whose server announced that extension. `create_junction` SHALL be false. Remote failures SHALL map to the typed errors already defined for SFTP write operations. Because SFTP exposes no node identity, `create_link` SHALL return no removal guard. `remove_link_guarded` SHALL return `Unsupported`.

#### Scenario: Server without the hard-link extension
- **WHEN** an SFTP session's server does not announce `hardlink@openssh.com`
- **THEN** capabilities for that mount report `create_hardlink: false` and a hard-link request is refused as `Unsupported`

#### Scenario: Remote symbolic link stores the requested text
- **WHEN** a relative symbolic link with target text `../shared/data` is created on an SFTP mount
- **THEN** reading the remote link returns exactly `../shared/data`
