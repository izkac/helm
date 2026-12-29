## ADDED Requirements

### Requirement: API represents cloud remotes and online-only availability
`quickthorn-api` SHALL add these additive shapes, guarded by the API schema snapshot:
- **Rows:** `availability` (`ordinary`, `online_only`, `always_kept`) on listing row snapshots.
- **Kinds:** `ProviderKind::Cloud`, and `ConnectionKind::Rclone` with its non-secret `remote` and `remote_root` fields.
- **Cloud queries:** a cloud status query (enabled, program found, version, minimum version, configuration path, locked), a remotes query (name and optional type), and a per-Location cloud capability matrix query.
- **Refusals:** typed cloud refusals (`CloudDisabled`, `RcloneMissing`, `RcloneTooOld`, `ConfigLocked`, `RemoteNotFound`, `AuthExpired`, `RateLimited`, `ReadOnlyRemote`, `AmbiguousName`, `EmptyFoldersUnsupported`, `DirectoryRenameUnsupported`, `BridgeStopped`).
- **Online-only results:** the viewer confirmation request for online-only files with `download` on `view.open`, the `online_only` skip reason in find, sync and checksum results, and online-only counts on transfer confirmations.

None of these shapes SHALL carry a secret value.

#### Scenario: API snapshot covers cloud and availability shapes
- **WHEN** `quickthorn-api` schema snapshot tests run
- **THEN** the additive enums, fields, queries and refusal shapes match the committed snapshot

#### Scenario: Older clients ignore new fields
- **WHEN** a row snapshot with `availability` is deserialized by a client type that predates the field
- **THEN** deserialization succeeds and the field is ignored
