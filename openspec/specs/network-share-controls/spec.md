# network-share-controls Specification

## Purpose
TBD - created by archiving change network-share-controls. Update Purpose after archive.
## Requirements
### Requirement: Servers remain browsable independently of shares
The shared product model SHALL distinguish an SMB server, a share endpoint, an OS mount and a saved shortcut. It SHALL derive server rows from known mounts, saved SMB endpoints and discovered SMB services, merging only justified canonical identities. Connecting one share MUST NOT remove the route to other shares. Display labels MUST NOT establish endpoint identity.

#### Scenario: One connected share keeps the server
- **WHEN** Storage on Atheneum is mounted
- **THEN** Atheneum remains browsable and Storage remains directly openable in the invoking pane

#### Scenario: Discovery disappears
- **WHEN** discovery no longer advertises a server that has saved or mounted shares
- **THEN** those known shares and their server remain accessible without claiming the server is reachable

### Requirement: Explicit share browsing is bounded and recoverable
An explicit product command SHALL enumerate SMB shares using supported OS facilities and expose a bounded result through the shared API and quickthorn-cli. The desktop SHALL offer a Server route in the invoking pane's active tab once it shows the Network view, with a server drill-in with filter, back, refresh, manual share entry, and connected/saved state. Browsing MUST be cancellable or safely abandoned with a bounded OS operation, and stale responses MUST NOT replace a newer server view. Normal discovery and cached queries MUST NOT initiate authentication or share enumeration.

#### Scenario: Enumerate and open another share
- **WHEN** the user browses Atheneum and selects Public while Storage is mounted
- **THEN** Public connects and opens in the invoking pane and Storage remains connected

#### Scenario: Enumeration fails or requires sign-in
- **WHEN** the OS cannot enumerate shares or authentication is cancelled
- **THEN** the UI reports the actionable reason, retains known shares and manual entry, and allows retry without inventing an empty successful listing

#### Scenario: Bounded results
- **WHEN** a server exposes more shares than the supported result window
- **THEN** the response is capped and explicitly indicates truncation so the user can filter or enter a known share

### Requirement: Disconnect targets one mount and preserves saved state
A shared command SHALL disconnect an eligible SMB share using the OS and refresh mount state before reporting success. It MUST NOT force unmount, remove saved shortcuts, disconnect sibling shares, or accept an ambiguous endpoint. Busy Quickthorn operations SHALL refuse disconnect with an actionable error. Affected panes and held view resources SHALL end in a safe local or explicit disconnected state. Unsupported or privileged mounts SHALL expose an honest capability/error rather than a successful no-op.

#### Scenario: Disconnect Storage only
- **WHEN** Storage and Public are mounted and the user disconnects Storage
- **THEN** Storage is no longer mounted, Public remains mounted, Storage's saved record remains and affected panes have valid state

#### Scenario: Busy or denied disconnect
- **WHEN** a transfer uses the mount or the OS refuses unmount
- **THEN** the operation reports why and does not claim that the share disconnected

### Requirement: Share controls are keyboard accessible
Places SHALL preserve arrow/Enter/Escape navigation, expose the active row to assistive technology and provide keyboard access to per-row actions. Network rows SHALL use readable server/share addresses and keep implementation paths in details. Row actions SHALL include Open or Connect, Disconnect when supported, Save or Edit saved location, and Copy address.

#### Scenario: Keyboard share action
- **WHEN** the user selects a share with the keyboard and opens its action menu
- **THEN** they can execute an available action and focus returns predictably without activating another share

### Requirement: Product entry points prove share identity and lifecycle
The implementation SHALL provide fixture-backed CLI acceptance through production commands and desktop acceptance through the existing native harness. Tests SHALL assert differing share contents, mount state, saved state and target pane identity rather than only successful command strings.

#### Scenario: Distinct share markers
- **WHEN** a fixture server has Storage and Public with different marker files
- **THEN** opening each through the product command returns its own marker and disconnecting one preserves the other's content

### Requirement: Share view stays compact and mount-specific
The server view SHALL show short share names with a single Status column and stable overflow actions; full canonical addresses and mount paths SHALL live in details/copy rather than repeated capacity blocks. Selecting an ambiguous endpoint SHALL require a concrete mount choice. Browse execution SHALL run outside the workspace lock and reconcile by request/server generation.

#### Scenario: Known shares survive failure
- **WHEN** authentication is cancelled during enumeration with two known shares
- **THEN** both remain marked as known/incomplete with retry and manual share entry

#### Scenario: Several instances
- **WHEN** one share has multiple mounts
- **THEN** the selected mount alone is opened or disconnected and sibling mounts remain unchanged

