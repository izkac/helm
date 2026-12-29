## ADDED Requirements

### Requirement: API represents Branch View pane mode and row relative paths
`quickthorn-api` SHALL expose additive `PaneMode::BranchView` metadata (root, scanning state, unreadable count, truncated flag), optional `relative_path` on `ListingRowSnapshot`, and optional `preserve_relative_paths` on transfer confirmation/request types, guarded by the API schema snapshot.

#### Scenario: API snapshot covers Branch View mode and row metadata
- **WHEN** `quickthorn-api` schema snapshot tests run
- **THEN** the updated `PaneMode`, `ListingRowSnapshot`, and transfer shapes match the committed snapshot
