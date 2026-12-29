## ADDED Requirements

### Requirement: Connect mounts an rclone remote through bounded attempts
`connections.attempt.begin` and `locations.connect` SHALL accept kind `rclone` with a remote name and optional root path. They SHALL use the existing bounded, cancellable attempt lifecycle and coalescing keys. Begins for the same configuration file, remote and root SHALL share one worker. A successful attempt SHALL start the bridge if needed, check that the remote exists, read its capability matrix, register a remote Location and mount the rclone provider at that Location's root. When the rclone configuration is encrypted, the password SHALL be resolved in this order: an explicit value, the credential store entry for that configuration file, then a typed `ConfigLocked` result that asks for it. Disconnect SHALL unmount only that remote. It SHALL stop the bridge when no cloud mount remains.

#### Scenario: Headless connect lists a cloud remote
- **WHEN** `quickthorn-cli` connects remote `media` from a `FakeRclone` configuration and lists its root
- **THEN** a remote Location for `media` is mounted and the listing window shows the fake's entries

#### Scenario: Unknown remote is refused before mounting
- **WHEN** a connect names a remote that the configuration does not define
- **THEN** the attempt ends with `RemoteNotFound` and no Location or mount is created

#### Scenario: Cancelled attempt leaves nothing mounted
- **WHEN** a cloud connect attempt is cancelled while the bridge is starting
- **THEN** the attempt reports cancelled, no Location is registered, and a bridge started only for that attempt is stopped
