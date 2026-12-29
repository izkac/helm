# mdns-discovery Specification

## Purpose
LAN service discovery via mDNS/DNS-SD (`_smb._tcp`, `_sftp-ssh._tcp`) behind a portable platform probe, with FakeDiscovery for CI and a headless discover product surface.
## Requirements
### Requirement: Discovery probe lives behind a portable platform trait
`quickthorn-platform` SHALL expose LAN service discovery behind a portable
`DiscoveryProbe` trait that returns a snapshot of discovered services (instance
name, DNS-SD service type, host, port, optional non-secret TXT map) plus typed
per-browse errors. Production MAY use a native mDNS/DNS-SD implementation;
tests and CI MUST be able to inject a fixture-backed fake that never opens
network sockets. All `#[cfg(target_os)]` / multicast socket code for discovery
MUST live in `quickthorn-platform`.

#### Scenario: FakeDiscovery returns fixture services
- **WHEN** a FakeDiscovery probe is loaded with fixture entries for SMB and SFTP
- **THEN** a browse returns both services with the fixture host/port fields and
  performs no network I/O

#### Scenario: Partial browse failure does not drop successes
- **WHEN** browsing one service type fails and the other succeeds
- **THEN** the snapshot still includes the successful services and reports the
  failure as a typed error

### Requirement: Browse SMB and SFTP DNS-SD types
A native discovery probe SHALL browse at least `_smb._tcp` and `_sftp-ssh._tcp`
(mDNS domain as required by the library, e.g. `.local.`). A browse MUST accept
an explicit timeout and MUST NOT hang indefinitely when the network is silent.

#### Scenario: Timeout completes with empty LAN
- **WHEN** a native browse runs with a short timeout and no services respond
- **THEN** the call returns within the timeout bound with an empty or
  partial service list and without panicking

#### Scenario: Resolved service carries host and port
- **WHEN** a service is resolved during browse
- **THEN** the snapshot entry includes a usable host (or address) and port for
  that instance

### Requirement: Headless discover product surface
Quickthorn SHALL expose a discover command in core and `quickthorn-cli`. The registered core
`locations.discover` command SHALL run the injected discovery probe, deduplicate and
deterministically sort results, cap the stored candidate set at 128 entries, and replace
a workspace-owned cached snapshot containing candidates plus typed partial errors. A
bounded workspace query SHALL expose that cache without opening sockets or registering
Locations. CI and product loops MUST prove discovery via a fixture/fake probe, not live
multicast.

#### Scenario: CLI discover with fixture
- **WHEN** `quickthorn-cli discover` runs with a discovery fixture containing one SMB and one SFTP service
- **THEN** both appear in the output and the process exits successfully

#### Scenario: Command publishes a bounded observable snapshot
- **WHEN** `locations.discover` runs against a fake containing duplicates, more than 128 unique candidates, and a per-type error
- **THEN** the next discovery query returns at most 128 unique deterministically ordered candidates plus the typed error

#### Scenario: Discover does not auto-register Locations
- **WHEN** discover lists a service
- **THEN** `locations.list` is unchanged unless the operator separately connects or an OS mount already exists

#### Scenario: Query does not browse
- **WHEN** the cached discovery snapshot is queried repeatedly
- **THEN** the injected probe call count does not increase

### Requirement: Workspace can own bounded continuous discovery

Quickthorn core SHALL offer an opt-in workspace lifecycle that repeatedly invokes the
existing bounded `DiscoveryProbe` browse without holding the workspace command
lock. It MUST keep at most 128 normalized candidates and 128 typed partial
errors, MUST replace the queryable snapshot atomically, MUST run at most one
continuous worker per workspace, and MUST stop the worker when the workspace is
dropped. Starting this lifecycle MUST NOT change the default one-shot behavior
of `quickthorn-cli discover`.

#### Scenario: Late service replaces the cached snapshot
- **WHEN** an injected probe first returns no services and a later bounded browse returns one SFTP service
- **THEN** a later discovery query returns that candidate without an explicit `locations.discover` command

#### Scenario: Equal snapshots do not publish repeated changes
- **WHEN** consecutive browses normalize to the same candidates and errors
- **THEN** the cached generation stays unchanged and no additional locations-change event is emitted

#### Scenario: Changed snapshots are bounded and debounced
- **WHEN** rapid probe snapshots add, change, and remove candidates inside one debounce window
- **THEN** the cache never exceeds its caps and consumers receive one change invalidation for the newest generation

#### Scenario: Workspace shutdown stops browsing
- **WHEN** a workspace with continuous discovery is dropped
- **THEN** its worker is signalled, finishes at most its bounded in-flight browse, and performs no later browse

#### Scenario: One-shot CLI remains one-shot
- **WHEN** `quickthorn-cli discover` runs without a continuous option
- **THEN** it invokes one bounded browse, prints that result, and exits

### Requirement: Broader LAN discovery merges independent bounded backends

The native DNS-SD probe SHALL browse `_afpovertcp._tcp`, `_nfs._tcp`,
`_webdav._tcp`, `_webdavs._tcp`, `_ftp._tcp`, and `_device-info._tcp` in
addition to the existing SMB and SFTP types under one shared deadline. Production
LAN discovery SHALL run DNS-SD and WS-Discovery concurrently behind one
`DiscoveryProbe`, merge and deterministically deduplicate their services and typed
errors, and return within one caller-provided timeout. A service-type or protocol
failure MUST NOT discard successful records from another type or backend.

#### Scenario: All DNS-SD families share one bounded browse
- **WHEN** native DNS-SD discovery starts
- **THEN** it requests all eight supported service types concurrently and returns their resolved records within the one explicit timeout

#### Scenario: One DNS-SD type fails beside successful types
- **WHEN** browsing one added service type fails while another type resolves a service
- **THEN** the snapshot keeps the resolved service and reports the failed type as a typed partial error

#### Scenario: Protocol snapshots merge without extending the deadline
- **WHEN** DNS-SD and WS-Discovery both run for one production browse
- **THEN** they execute concurrently, return within one timeout bound, and expose both successful record sets in deterministic order

#### Scenario: One protocol backend fails beside another success
- **WHEN** WS-Discovery fails and DNS-SD returns a service, or the reverse occurs
- **THEN** the merged snapshot keeps the successful service and reports the failed backend error

#### Scenario: Duplicate records collapse deterministically
- **WHEN** child probes return repeated records with the same service identity and endpoint
- **THEN** the merged snapshot contains one stable record for that identity and endpoint

#### Scenario: CLI remains one bounded merged browse
- **WHEN** `quickthorn-cli discover` runs without a fixture
- **THEN** it invokes the production composite once, prints its merged bounded result, and exits

