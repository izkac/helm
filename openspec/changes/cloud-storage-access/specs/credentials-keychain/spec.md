## ADDED Requirements

### Requirement: Cloud bridge secrets stay outside Quickthorn files
Cloud tokens and keys SHALL remain in the user's rclone configuration, and Quickthorn MUST NOT read or copy them. A password for an encrypted rclone configuration SHALL be stored only after explicit consent. It SHALL be stored in the OS credential store under service `quickthorn.rclone`, with the configuration file path as the account, and SHALL be passed to the bridge only through its environment. The per-session bridge credential MUST NOT be stored in the credential store or any file. The fake credential store SHALL support the same service for tests.

#### Scenario: Configuration password stored on consent only
- **WHEN** a cloud connect succeeds with an explicit configuration password and storage consent
- **THEN** the credential store holds that password under `quickthorn.rclone` for that configuration path, and no Quickthorn-owned file contains it

#### Scenario: Declined storage keeps nothing
- **WHEN** the same connect succeeds without storage consent
- **THEN** the credential store has no `quickthorn.rclone` entry for that path
