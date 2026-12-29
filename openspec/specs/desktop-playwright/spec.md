# desktop-playwright Specification

## Purpose
Linux Playwright smoke against the real `quickthorn-desktop` webview via a
feature-gated bridge — complementary to `QUICKTHORN_UI_AUTORUN`, presentation-only.

## Requirements

### Requirement: Playwright drives the real desktop webview on Linux

The desktop Playwright harness SHALL attach to a real `quickthorn-desktop` process
webview (not a mocked browser-only frontend) when the e2e build feature is
enabled, using a bridge suitable for Linux WebKitGTK.

#### Scenario: Smoke attaches to the running shell

- **WHEN** CI or the change e2e script starts `quickthorn-desktop` built with the
  e2e feature under `xvfb` on a fixture directory
- **THEN** Playwright connects through the bridge and can query the webview
  DOM within a bounded timeout

#### Scenario: Interactive builds omit the bridge

- **WHEN** `quickthorn-desktop` is built without the e2e feature
- **THEN** the Playwright bridge is not active and normal interactive use is
  unchanged

### Requirement: Thin smoke asserts panes, rows, and one key chord

The Playwright suite SHALL include a smoke that fails unless both panes are
visible with at least one row each and one keyboard chord produces an
observable DOM change (active pane or cursor). Assertions MUST be
presentation-only.

#### Scenario: Dual panes with rows pass

- **WHEN** the smoke runs against a fixture directory that lists entries
- **THEN** left and right pane hooks are visible and each shows ≥1 row

#### Scenario: One chord updates the UI

- **WHEN** the smoke sends one navigation or focus chord (Tab or Enter)
- **THEN** the DOM reflects the change and the smoke exits zero only then

#### Scenario: Empty or placeholder UI fails

- **WHEN** the webview shows the missing-frontend placeholder or no pane rows
- **THEN** the smoke fails rather than reporting success

### Requirement: Linux CI runs the Playwright smoke

Linux CI SHALL run the Playwright smoke unattended under `xvfb` on every
push path that already builds the desktop shell. The suite is complementary
to `QUICKTHORN_UI_AUTORUN` and MUST NOT replace it.

#### Scenario: CI smoke is a gate

- **WHEN** the Linux desktop CI job runs
- **THEN** a failing Playwright smoke fails the job

#### Scenario: Autorun remains

- **WHEN** the same CI configuration is inspected
- **THEN** the existing `QUICKTHORN_UI_AUTORUN` acceptance step is still present

### Requirement: Playwright covers real pointer and splitter interactions
The Linux real-webview suite SHALL drive row modifier clicks, background-tab activation, tab close propagation, pointer splitter drag, and keyboard splitter resize against a running desktop process. Tests SHALL assert core or persisted state for domain claims and DOM geometry/accessibility for presentation claims.

#### Scenario: Modifier clicks reach core state
- **WHEN** Playwright Ctrl-clicks and Shift-clicks fixture rows
- **THEN** a fresh core query reports the expected cursor and selected rows

#### Scenario: Tab close remains independent
- **WHEN** Playwright closes a background tab
- **THEN** the tab disappears while the prior active tab and pane remain active

#### Scenario: Splitter supports pointer and keyboard
- **WHEN** Playwright drags the separator and then resizes it with the keyboard
- **THEN** pane geometry and the separator's accessible current value change within bounds

### Requirement: Real WebKit proves live pane chrome
A dedicated real-webview fixture/spec SHALL prove fixture-derived sort toggles/row order, nested navigation/breadcrumb return, Ctrl+F live filtering with exact-window `N matches`, Escape clear/row-focus return, and local Location opening. It SHALL assert the exact pane-labelled native sort group/buttons (`aria-pressed`, direction names/indicators, no `aria-sort`), breadcrumb nav/current location, pane-labelled search, one polite region per pane with unchanged-announcement suppression, failure alert contract where observable, and actual WebKit focus. The spec SHALL use only production UI/plugin calls sequentially, fail closed on placeholders, and MUST NOT access core or bridge directly.

#### Scenario: Fixture drives domain and accessibility effects
- **WHEN** the dedicated spec drives both panes' controls
- **THEN** DOM observations prove fixture row ordering, path, exact-window count, cleared filter/focus, opened root, and required real-WebKit attributes

#### Scenario: Lifecycle edge states stay out of real-WebKit fixture
- **WHEN** Streaming/Slow/Failed precedence needs deterministic coverage
- **THEN** pure state tests provide it without a deterministic slow/failure provider in WebKit

### Requirement: Product-loop build selects the instrumented release binary
The change `e2e.json` SHALL run actual CLI-binary integration coverage, build frontend assets, build desktop release with `--features e2e-testing`, then run the dedicated spec against that exact build.

#### Scenario: Stub or stale binary cannot satisfy the loop
- **WHEN** Forge executes the product loop
- **THEN** CLI tests, asset build, and feature-gated release build succeed before the dedicated real-WebKit spec

### Requirement: Real WebKit proves the function-key bar
The real-webview Playwright suite SHALL cover the function-key bar through the
product: that it renders buttons with live key-caps sourced from the registry,
that clicking a file-command button fires the mapped core command (observed via
its effect, not a mock), that the relocated toolbar Settings menu opens the routed
overlays even with the bottom bar hidden, and that hiding the bar persists across a restart. Buttons SHALL be
located by stable test-ids.

#### Scenario: Bar renders live key-caps
- **WHEN** the desktop boots with the default keymap
- **THEN** the fn-bar shows buttons whose key-caps match the live bindings (e.g. `F5`, `Delete` when bound, `Ctrl+P`)

#### Scenario: Clicking a button fires the core command
- **WHEN** the test focuses a pane and clicks the F3 (`view.open`) button
- **THEN** the viewer surface opens, proving the core command was dispatched

#### Scenario: Menu button opens a routed overlay
- **WHEN** the test activates the relocated toolbar menu button and chooses Settings
- **THEN** the Settings overlay opens through the same routing the palette uses

#### Scenario: Hidden state persists across restart
- **WHEN** the test hides the fn-bar and restarts the desktop
- **THEN** the bar is absent on the next launch, reflecting the persisted `ui.fn_bar_hidden`

### Requirement: Real WebKit proves the file context menu
The real-webview Playwright suite SHALL right-click a non-cursor fixture row and prove
that the resulting menu is live-registry projected, accessible, viewport-contained, and
targets that row through observable product effects. It SHALL also cover Shift+F10,
keyboard traversal, Escape focus restoration, a routed overlay action, and a
prompt-backed file action without direct core or bridge access.

#### Scenario: Right-click View targets the chosen row
- **WHEN** Playwright right-clicks a non-cursor file row and activates View
- **THEN** the viewer opens for that row and the menu is closed

#### Scenario: Prompt-backed action changes the fixture
- **WHEN** Playwright reopens the menu, chooses a prompt-backed file action, and confirms it
- **THEN** the file listing shows the resulting domain change

#### Scenario: Keyboard path restores list focus
- **WHEN** Playwright opens the menu with Shift+F10, traverses actions, and presses Escape
- **THEN** the popup closes and actual WebKit focus returns to the originating file list

### Requirement: Real WebKit proves in-app cross-pane drag and drop
The Linux real-webview suite SHALL drive in-app drag events against the packaged Tauri WebKit process and assert durable filesystem or fresh-listing effects. It SHALL distinguish copy from move, prove chosen-set behavior, prove invalid drops submit no work, and verify that destination feedback clears. A DOM-only event or class assertion MUST NOT satisfy the file-operation claims.

#### Scenario: Default drop copies and preserves the source
- **WHEN** the suite drags an unselected fixture file to the opposite pane without Shift
- **THEN** the destination contains the same bytes, the source remains, and the destination feedback clears

#### Scenario: Shift-drop moves the source
- **WHEN** the suite Shift-drops a distinct fixture file onto the opposite pane
- **THEN** the destination contains the same bytes, the source no longer exists, and the queue reaches a terminal successful state

#### Scenario: A selected set moves together
- **WHEN** the suite selects multiple fixture entries and drags within that chosen-set state
- **THEN** the destination observes every selected entry through the existing copy/move job path

#### Scenario: Invalid drop has no domain effect
- **WHEN** the suite attempts a same-pane or stale-tab drop
- **THEN** fresh listings and fixture storage show that no source or destination entry changed

### Requirement: Real WebKit proves live-keymap Help
The Linux real-webview suite SHALL open Keyboard Help in the exact packaged release process and prove it is a complete, searchable projection of the active command registry. The suite MUST use production chords and visible controls, MUST NOT call application internals, and SHALL prove a binding changed through the real Config UI appears after Help is reopened.

#### Scenario: F1 exposes complete live bindings
- **WHEN** the suite focuses a pane, presses F1, and compares Help with the command palette or registry surface
- **THEN** every command is represented, `F5` search finds Copy, alternate chords and `Unbound` are honest, and the search field is focused

#### Scenario: Real rebind updates Help
- **WHEN** the suite rebinds a suitable command through the Config UI and reopens Help
- **THEN** searching the new chord shows that command and the old chord is no longer presented for it

#### Scenario: Escape restores the exact pane
- **WHEN** Help is dismissed with Escape after opening from a pane list
- **THEN** the dialog is absent and that originating list owns focus

### Requirement: V2-b daily workflow is accepted through pointer and keyboard paths
The packaged-WebKit suite SHALL run two isolated chained workflows covering navigate → filter → select → copy → rename → view → find. In the pointer workflow, every navigation and action choice MUST use a visible pointer surface; text entry MAY use normal field input but no shortcut or action key. In the keyboard workflow, no pointer action is permitted. Each workflow SHALL assert durable filesystem bytes and visible viewer and find outcomes rather than only control visibility.

#### Scenario: Pointer-driven workflow completes
- **WHEN** the suite uses rows, filters, context actions, function-key controls, prompts, viewer controls, and find controls without shortcut or action keys
- **THEN** the selected fixture is copied to the navigated destination, renamed as intended, viewed with matching content, and found through visible results

#### Scenario: Keyboard-only workflow completes
- **WHEN** the suite performs the same workflow using only focus, chords, navigation keys, and typed field input
- **THEN** the isolated fixture reaches the same durable and visible outcomes without a pointer action

#### Scenario: Discoverability surfaces cover every command
- **WHEN** the final V2-b suite compares registered commands with palette and Help entries and exercises fn-bar and context surfaces
- **THEN** every registered command is discoverable through at least palette and Help while common file actions remain reachable through their additional mouse surfaces

### Requirement: Workspace redesign is accepted visually and through real workflows
The existing Linux real-Tauri/WebKitGTK suite SHALL capture all canonical views and required supplemental states from VISUAL-CONTRACT.md using the current exact instrumented build. It SHALL retain region-by-region comparisons against immutable concept hashes and record accepted-render goldens only after fidelity acceptance. Full acceptance SHALL also execute pointer-only and keyboard-only navigation, filter, selection, copy, settings and queue workflows against isolated fixtures and assert actual file/stored-state outcomes.

#### Scenario: A complete redesign has visual and functional evidence
- **WHEN** the final shell change is marked complete
- **THEN** Daylight, Night and Settings-in-context have passing region verdicts and the real workflows have matching file/settings outcomes.

#### Scenario: Stale binary cannot produce acceptance
- **WHEN** the selected desktop binary lacks the current built frontend
- **THEN** the acceptance run fails before approving screenshots.

#### Scenario: Native platform coverage remains honest
- **WHEN** Linux was run but Windows/macOS runtime access is unavailable
- **THEN** the report states Linux runtime results and separately identifies unverified target-platform runtime checks.

### Requirement: Real WebKit proves active-first operation inspection
The existing instrumented desktop harness SHALL drive actual operation commands and Queue/Details controls. It SHALL verify active-before-history, individually addressed actions, independent overall/current-file progress, conflict/recovery routing, retained errors, bounded file windows and dismissal that leaves work running. Assertions SHALL include domain state/file outcomes rather than strings alone. Screenshots SHALL use real controlled operations, not replaced DOM labels or fabricated production state.

#### Scenario: History cannot obscure active work
- **WHEN** the real desktop opens Queue after many terminal jobs and a controlled running/queued pair
- **THEN** Active opens with unfinished work visible without scrolling through History and each valid action targets the correct job

#### Scenario: Detail dismissal does not cancel
- **WHEN** a pointer or keyboard user opens Details, pauses/resumes and closes it
- **THEN** focus returns safely, the operation keeps running and final file contents confirm completion

#### Scenario: Row regrouping cannot cancel the wrong operation
- **WHEN** a neighbor changes state during pointer activation or keyboard navigation
- **THEN** the selected control retains its job identity and no replacement job receives a command

### Requirement: Operations redesign has explicit visual acceptance
Implementation SHALL capture single, two, expanded-many and detail-dialog views at 1280×800 and 1024×768 in Daylight and Night, with supplemental Dark/System, enlarged-text, long-path, keyboard-focus and reduced-motion checks. It SHALL compare operation regions against reviewed references and the written corrections for Overall labels, exact tracks, fixed action slots and truthful fixture data. Evidence SHALL record the current binary/environment and actual e2e results under the operations evidence directory. Original approved shell/settings images MUST remain unchanged and regression goldens SHALL follow visual acceptance rather than replace it.

#### Scenario: Compact queue preserves readable controls
- **WHEN** two operations with long paths are captured at the smallest supported viewport
- **THEN** their controls remain separate, readable and unclipped, with no horizontal document overflow

#### Scenario: Unsupported platform proof is not implied
- **WHEN** runtime captures are available only on Linux
- **THEN** evidence identifies that scope and does not claim Windows/macOS native verification

### Requirement: Native desktop proves network browsing and switcher states
The existing instrumented native webview harness SHALL drive N01–N05, N17, N19 and N22 with fixture-backed commands, pointer and keyboard. Acceptance SHALL cover 1280x800 and 1024x768, 25/50/75 percent pane splits, Daylight/Night plus Dark/System state checks, long addresses, stable focus and capability refusals. Captures SHALL follow reviewed references and enumerated corrections and record actual e2e outcomes/platform limits without substituting DOM text for product state.

#### Scenario: Open share through Network
- **WHEN** the user opens the right switcher, browses a server and chooses a fixture share
- **THEN** the right File window contains that share's marker and left tab state is retained

#### Scenario: Incomplete browse remains useful
- **WHEN** fixture enumeration fails after known shares exist
- **THEN** known rows, retry/manual entry and keyboard menus remain reachable in the real webview

### Requirement: Native desktop proves unified connection setup and management
The existing native harness SHALL exercise N06–N12, N15–N16, N18, N20–N21 and N19 integration through real core commands and fake/local network fixtures. It SHALL verify field validation, protocol draft retention, optional secret storage, first/changed key steps, OS wait abandonment, dirty editing, rename/forget and connected-but-unsaved outcomes. Visual evidence SHALL use the common modal/form composition, reviewed image corrections, both supported desktop test sizes and semantic themes; OS differences SHALL be recorded honestly.

#### Scenario: Successful explicit connection
- **WHEN** the user completes setup for a fixture endpoint
- **THEN** the intended pane contains the endpoint's marker and saved state matches explicit choices

#### Scenario: Denied trust
- **WHEN** a changed host key is reported
- **THEN** the real modal has no accept override and no connection is registered

#### Scenario: Connection then save error
- **WHEN** record storage is denied after fixture connection succeeds
- **THEN** Retry save leaves the same mount usable and does not invoke another authentication

### Requirement: Native desktop proves remote recovery and complete networking flow
The existing native desktop harness SHALL exercise N13–N14 plus startup summary, deliberate disconnect, failed restore, folder denied/missing and operation-state variants using real bridge/core commands and controlled fixtures. Final acceptance SHALL walk N01–N22 across the three networking changes, check keyboard/focus, resize, themes and operation links, and record native evidence separately from static mockups. Unavailable OS runtime coverage SHALL be reported explicitly rather than counted as passed.

#### Scenario: Recover the right pane
- **WHEN** a real SFTP fixture interrupts a tab while the sibling pane remains local
- **THEN** the native app presents N13 then the actual terminal or restored state, keeps the sibling usable and preserves the remote breadcrumb without late navigation theft

#### Scenario: Startup avoids a modal storm
- **WHEN** several saved locations require user action at launch
- **THEN** local panes become usable, no credential modal opens automatically, and one dismissible summary opens the per-record reasons

#### Scenario: Final network walkthrough
- **WHEN** all three networking changes are implemented
- **THEN** the evidence maps N01–N22 to command-backed screens and checks narrow windows, keyboard access and truthful queue outcomes

### Requirement: Real WebKit proves right-click keeps marks
The real-webview Playwright suite SHALL mark fixture rows, right-click a different unmarked row, run a menu action, and prove through observable product effects that the action targeted only the right-clicked row and that the marked rows remain marked while the right-clicked row never shows as marked.

#### Scenario: Right-click on an unmarked row leaves marks alone
- **WHEN** Playwright marks two fixture rows, right-clicks a third unmarked row and activates a row action
- **THEN** the action's effect concerns only the third row, the two rows still render as marked, and the third row does not render as marked
