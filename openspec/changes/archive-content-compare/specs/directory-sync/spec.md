## ADDED Requirements

### Requirement: Compare archives by content in one step

Quickthorn SHALL start a Directory Sync comparison from two selected archives, or a selected archive and a folder, with content comparison on and dates ignored. Other selections SHALL be refused with a reason. The comparison SHALL be read-only until an approved sync plan is applied under the existing rules.

#### Scenario: Two builds of the same tree

- **WHEN** two ZIPs contain the same files with different timestamps and one changed member
- **THEN** only the changed member is classified as differing

#### Scenario: Archive against its source folder

- **WHEN** an archive is compared with the folder it was built from
- **THEN** every member is classified as equal content

### Requirement: Unreadable archive members are unverified

Archive members that cannot be read because of encryption or an unsupported method SHALL be classified as unverified with a reason and SHALL count as incomplete coverage.

#### Scenario: Encrypted member

- **WHEN** one member is encrypted
- **THEN** it is reported as unverified, not equal, and sync apply refuses deletions affected by it
