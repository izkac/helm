# credentials-keychain Specification

## Purpose
TBD - created by archiving change phase-5-credentials-keychain. Update Purpose after archive.
## Requirements
### Requirement: Credential store uses OS keychain
`quickthorn-platform` SHALL provide a portable `CredentialStore` that persists secrets
via the OS credential store (`keyring`: Secret Service / Windows Credential
Manager / macOS Keychain) in production. Quickthorn MUST NOT write passwords or other
auth secrets into Quickthorn-owned configuration files (TOML/JSON under the app data
or config trees).

#### Scenario: Set then get round-trip
- **WHEN** a caller stores an SFTP password under service `quickthorn.sftp` and account
  `user@host:port` through the production keychain backend
- **THEN** a subsequent get for the same service/account returns that password
  and no Quickthorn config file contains the secret

#### Scenario: Missing credential is typed
- **WHEN** a caller gets a credential that was never stored
- **THEN** the store returns a typed not-found error without panicking

### Requirement: Fake credential store for tests
`quickthorn-platform` SHALL provide an in-memory `FakeCredentialStore` (or equivalent)
that implements the same port for unit and integration tests so CI does not
require a live Secret Service / Keychain daemon.

#### Scenario: Fake store without OS keychain
- **WHEN** tests inject the fake store and set/get/delete a secret
- **THEN** the operations succeed in-process without contacting the OS keychain

### Requirement: Credential existence is checkable without retrieving the secret
The credential store SHALL offer an existence check that reports whether a secret is
stored for a service/account pair without returning the secret itself. The fake
credential store SHALL implement the same check for tests.

#### Scenario: Existing credential reports present
- **WHEN** a secret was stored for an account and the existence check is called
- **THEN** it reports present and no secret material is returned or logged

#### Scenario: Missing credential reports absent without error noise
- **WHEN** no secret is stored for an account and the existence check is called
- **THEN** it reports absent as a normal result, not as an error

#### Scenario: Fake store parity
- **WHEN** tests use the fake credential store
- **THEN** the existence check behaves identically to set/get expectations without touching an OS keychain

