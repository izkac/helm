## ADDED Requirements

### Requirement: Local listings carry sync-folder placeholder availability
The local provider SHALL set each entry's availability from the enumeration data it already has. On Windows that is the attributes in the bulk directory record, or in the entry-by-entry fallback. On macOS it is the `st_flags` of the existing per-entry `lstat`. Decoding SHALL be a pure function in `quickthorn-platform`. On Linux every entry SHALL be `Ordinary`. Listing MUST NOT open, read or query an entry, nor issue any extra directory query, to determine availability, and MUST NOT trigger a download of a placeholder's content.

#### Scenario: Windows parity includes availability
- **WHEN** the Windows bulk reader and entry-by-entry enumeration list the same directory
- **THEN** they report identical availability for every entry, in addition to the fields they already match

#### Scenario: No extra request for availability
- **WHEN** a Windows directory is listed through the bulk reader
- **THEN** the number of directory queries and per-entry metadata requests is the same as before availability was reported

#### Scenario: Linux reports ordinary
- **WHEN** a Linux directory is listed
- **THEN** every entry's availability is `Ordinary`
