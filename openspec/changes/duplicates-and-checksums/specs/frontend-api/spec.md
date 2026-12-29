## ADDED Requirements

### Requirement: API exposes duplicate-find criteria, group metadata, and checksum reports
`quickthorn-api` SHALL expose additive `DuplicateCriteria`, `duplicate_group_id` on Find hit rows, `file.checksum_create` / `file.checksum_verify` arguments, and bounded checksum verification report snapshots, guarded by the API schema snapshot.

#### Scenario: API snapshot covers duplicate-find and checksum shapes
- **WHEN** `quickthorn-api` schema snapshot tests run
- **THEN** the updated Find and checksum API shapes match the committed snapshot
