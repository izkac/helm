# ws-discovery Specification

## Purpose
TBD - created by archiving change networking-broader-discovery. Update Purpose after archive.
## Requirements
### Requirement: Publication Services computers are discovered through a bounded platform probe

`quickthorn-platform` SHALL provide a WS-Discovery implementation behind the existing
`DiscoveryProbe` trait. A browse MUST send a link-local IPv4 SOAP-over-UDP probe
for Microsoft Publication Services `pub:Computer`, MUST accept only related
computer ProbeMatch responses, MUST cap accepted datagrams and matches, and MUST
return by the caller-provided timeout. WS-Discovery socket and XML work MUST remain
inside `quickthorn-platform`.

#### Scenario: Related computer response becomes an advisory service
- **WHEN** a bounded probe receives a related ProbeMatch whose Types include `pub:Computer` and whose XAddr or datagram source identifies a host
- **THEN** the snapshot contains one non-secret Publication Services computer record suitable for an OS-mount hint

#### Scenario: Generic WSD device is ignored
- **WHEN** a related ProbeMatch advertises a printer, scanner, camera, or generic device without `pub:Computer`
- **THEN** the snapshot contains no candidate for that response

#### Scenario: Unrelated and malformed datagrams cannot create candidates
- **WHEN** a datagram has a different `RelatesTo`, exceeds the size bound, lacks a usable host, or contains malformed XML
- **THEN** the probe ignores it without panicking or following any response URL

#### Scenario: Silent network remains bounded
- **WHEN** no WS-Discovery target responds
- **THEN** the probe returns by the explicit timeout with no services and without hanging

#### Scenario: Socket failure is a partial backend error
- **WHEN** WS-Discovery socket setup, send, or receive fails after zero or more valid matches
- **THEN** the snapshot preserves accepted matches and reports one typed WS-Discovery error without secrets
