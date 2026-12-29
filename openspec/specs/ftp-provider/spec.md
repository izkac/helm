# ftp-provider Specification

## Purpose
Provides a synchronous `VfsProvider` for FTPS (explicit and implicit TLS) and opt-in plain FTP over passive connections, integrated with Quickthorn's Locations, Connection Manager, and operation engine.

## Requirements

### Requirement: FTP/FTPS provider lists, reads, and writes over passive connections without TLS downgrade
`quickthorn-vfs` SHALL provide an `FtpProvider` implementing `VfsProvider` over passive (`EPSV`/`PASV`) connections supporting `tls_mode` of `explicit` (default for FTPS), `implicit`, or `none` (explicit opt-in plain FTP). When TLS is enabled, certificate or handshake failure MUST return a typed connection/TLS error and MUST NOT silently downgrade to plaintext. Listing SHALL prefer RFC 3659 `MLSD` with fallback parsing for legacy `LIST`, returning `None` for unknown timestamps rather than fabricated values. Streaming reads SHALL support offset resume on reconnect; writes SHALL stage and rename on commit when supported and report capabilities honestly.

#### Scenario: FTPS lists and transfers files against embedded fixture
- **WHEN** `FtpProvider` connects with explicit TLS to the test FTPS server
- **THEN** listing, streaming read, mkdir, staged write, rename, and delete pass the shared provider conformance checks

#### Scenario: Failed FTPS handshake never downgrades to plain FTP
- **WHEN** connect specifies `ftps` against a server that refuses `AUTH TLS`
- **THEN** connect fails with a typed TLS error and no credentials are sent in plaintext
