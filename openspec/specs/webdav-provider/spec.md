# webdav-provider Specification

## Purpose
Provides a synchronous `VfsProvider` for WebDAV servers over HTTPS (default) and opt-in plain HTTP, supporting directory browsing, streaming transfers, and safe XML parsing.

## Requirements

### Requirement: WebDAV provider lists, streams, and mutates resources safely
`quickthorn-vfs` SHALL provide a `WebDavProvider` implementing `VfsProvider` over HTTPS (default, TLS-verified) and explicit opt-in HTTP using standard WebDAV methods (`PROPFIND` depth 1 for listing, `GET` with `Range` for streaming/resume reads, `PUT`, `MKCOL`, `MOVE`, `DELETE`). XML `PROPFIND` responses MUST be parsed with strict size/entity caps (no external entity expansion / XXE) and handle standard DAV namespace prefixes cleanly. Server refusals (401/403/404/405/409/412) SHALL map to typed `VfsError` variants without panicking.

#### Scenario: WebDAV provider passes CRUD and streaming reads against embedded fixture
- **WHEN** `WebDavProvider` connects over HTTPS to the embedded WebDAV fixture
- **THEN** `list`, `stat`, `read` (including offset seek), `mkdir`, `write`, `rename`, and `delete` succeed and pass conformance checks

#### Scenario: Malformed or hostile XML response fails typed without panic
- **WHEN** a WebDAV server returns invalid XML or entity-expansion payloads in `PROPFIND`
- **THEN** `list` returns a typed `VfsError` without panicking or excessive memory allocation
