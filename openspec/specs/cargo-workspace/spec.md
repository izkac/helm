# cargo-workspace Specification

## Purpose
TBD - created by archiving change phase-0-bedrock. Update Purpose after archive.
## Requirements
### Requirement: Workspace matches architecture layout
The repository SHALL be a single Cargo workspace whose members include `crates/quickthorn-api`, `crates/quickthorn-core`, `crates/quickthorn-vfs`, `crates/quickthorn-ops`, `crates/quickthorn-platform`, `crates/quickthorn-testkit`, `apps/quickthorn-cli`, `apps/quickthorn-desktop`, and `apps/quickthorn-tui`.

#### Scenario: Workspace builds
- **WHEN** a developer runs `cargo build --workspace`
- **THEN** every workspace member compiles successfully

### Requirement: Dependency rule for quickthorn-api
`quickthorn-api` MUST NOT depend on any other internal Quickthorn crate. Other crates MAY depend on `quickthorn-api`.

#### Scenario: Metadata respects boundary
- **WHEN** workspace dependency metadata is inspected
- **THEN** `quickthorn-api` has no path dependency on `quickthorn-core`, `quickthorn-vfs`, `quickthorn-ops`, `quickthorn-platform`, `quickthorn-testkit`, or app crates

