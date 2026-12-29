# shell-acceptance Specification

## Purpose
TBD - created by archiving change phase-2b-i-desktop-shell. Update Purpose after archive.
## Requirements
### Requirement: The shell is proven by a scripted run, not by looking at it
The shell SHALL be verifiable without a human at the keyboard: an autorun mode that opens a window, drives a **scripted** interaction, measures, prints a machine-readable result to stdout, and exits.

The scroll must be scripted rather than manual because a human produces a different velocity every run, and comparing results across machines is the entire point of measuring at all.

#### Scenario: The acceptance run completes unattended
- **WHEN** the shell is started in autorun mode
- **THEN** it renders, performs the scripted interaction, prints its measurements, and exits without input

#### Scenario: A shell that renders nothing fails the run
- **WHEN** the webview fails to map a window or render a frame
- **THEN** the run fails rather than reporting an empty success

### Requirement: Structural assertions run everywhere; timing assertions run where they mean something
The acceptance run SHALL **always** assert what does not depend on the host's graphics: that a window rendered, that a full window of rows was populated, and that windowed queries stayed within the R2 roundtrip budget.

It SHALL enforce the 60 fps frame budget **only** where the environment declares the hardware can be trusted to measure it, following the existing benchmark-budget precedent. Where it is not enforced, the run still executes and still reports its numbers.

A gate that is always red is ignored within a week, and asserting 60 fps on a software renderer would be always red. Asserting nothing about frames would instead let R9 quietly stop being tracked.

#### Scenario: Structural assertions hold on any host
- **WHEN** the acceptance run executes on a host with no GPU acceleration
- **THEN** the render, full-window and roundtrip assertions still run and still gate the result

#### Scenario: The frame budget is enforced only where declared
- **WHEN** the acceptance run executes on a host that has not declared trustworthy graphics
- **THEN** frame times are measured and reported but do not fail the run

#### Scenario: Numbers are reported regardless
- **WHEN** the acceptance run completes on any host
- **THEN** its frame-time and roundtrip measurements appear in the machine-readable output

### Requirement: Measurements state the hardware they came from
Reported results SHALL identify whether the host was declared trustworthy for timing, so a number cannot be quoted later without its caveat.

Frame rates measured on the development machine — a virtual guest with a software adapter — are inconclusive by construction (`docs/benchmarks.md` rule 0). A number that travels without that context will eventually be cited as evidence.

#### Scenario: An untrusted host is marked as such
- **WHEN** the acceptance run reports from a host that has not declared trustworthy graphics
- **THEN** the output marks its timing figures as unenforced

### Requirement: R9 remains open until measured on real hardware
Documentation SHALL continue to record R9 as unresolved until the frame budget has been measured on bare metal, across both display servers, on more than one GPU vendor. Shipping this shell SHALL NOT be treated as having answered it.

#### Scenario: The risk register still shows R9 open
- **WHEN** a reader consults the risk register after this change ships
- **THEN** R9 is still marked open, with the reason no development-machine measurement can close it

### Requirement: Overlay smoke is autorunnable

The desktop acceptance/autorun surface SHALL include a scripted path that
opens the command palette (or hotlist) overlay, performs a pick that has a
domain side effect, prints a machine-readable success/failure token, and
exits without human input.

#### Scenario: Palette or hotlist autorun completes

- **WHEN** the shell is started with the overlays autorun scenario enabled
- **THEN** it opens the overlay, completes the scripted pick, prints a
  success token only if the domain side effect occurred, and exits

### Requirement: Session restore round-trip is product-loop proven

Session restore SHALL be proven by an executable headless product loop:
open a workspace with an injectable session store, mutate panes/tabs/cursor/
selection/history, flush or close, reopen with the same store, and assert
the restored domain state matches. The loop MUST fail if restore is a no-op
(fresh defaults despite a flushed snapshot).

#### Scenario: CLI reopen restores flushed state

- **WHEN** the change's e2e script drives `quickthorn-cli workspace` through
  mutate → flush → reopen against a temp `session.toml`
- **THEN** the script reports success only when restored paths, tabs, active
  side, cursor/selection names, and history stacks match the pre-close state

### Requirement: Playwright smoke is an MVP acceptance gate on Linux

In addition to autorun modes, the shell acceptance surface SHALL include a
Playwright smoke against the real desktop webview on Linux CI: dual panes
visible with rows, plus one keyboard chord with an observable UI effect. The
smoke MUST fail on attach timeout, missing frontend assets, or empty panes.

#### Scenario: Playwright smoke completes unattended

- **WHEN** the Linux CI (or change e2e) Playwright smoke runs under `xvfb`
- **THEN** it attaches, asserts panes and rows, exercises one chord, and
  exits non-zero on failure without human input

#### Scenario: Autorun is not removed

- **WHEN** Playwright smoke is added
- **THEN** existing `QUICKTHORN_UI_AUTORUN` structural acceptance remains a separate
  required gate

### Requirement: Locations menu smoke is autorunnable

The desktop acceptance/autorun surface SHALL include a scripted path that
opens the locations overlay (via `panel.drive_menu` or equivalent), picks a
known location from an injectable drives fixture when needed, asserts the
target pane path changed, prints a machine-readable success/failure token,
and exits without human input.

#### Scenario: Locations autorun completes

- **WHEN** the shell is started with the locations-menu autorun scenario
  enabled
- **THEN** it opens the overlay, completes the scripted pick, prints a
  success token only if the pane navigated to the chosen location root, and
  exits

### Requirement: Config UI smoke is autorunnable

The shell SHALL carry an autorun mode that drives the Config UI against a real window and reports a
machine-readable result, in the same shape as the existing intro, overlays, locations-menu and
theme-cycle modes.

The capabilities behind this surface are already proven headless; what this mode proves is that a
person at the window can reach them.

#### Scenario: The autorun mode reports a result

- **WHEN** the shell is started in the Config UI autorun mode
- **THEN** it opens the Config UI, exercises it, and reports a machine-readable success or failure
  token

#### Scenario: The mode fails when the surface is unreachable

- **WHEN** the Config UI cannot be opened or its controls cannot be driven
- **THEN** the autorun reports failure rather than exiting successfully

### Requirement: Playwright covers the paths that were broken

The Playwright suite SHALL cover the three desktop capabilities this slice makes reachable: the
theme becoming selectable from the window, a chord being rebound and reported, and the
permanent-delete chord producing a confirmation prompt rather than doing nothing.

These three are named because each was a live defect before this slice: the theme had no picker,
rebinds were refused for want of an attached store, and the permanent-delete chord was dead in the
window.

#### Scenario: Theme selection is covered

- **WHEN** the suite selects a theme in the Config UI
- **THEN** it asserts the shell reflects that theme

#### Scenario: Rebinding is covered

- **WHEN** the suite rebinds a chord through the Config UI
- **THEN** it asserts the new binding is reported and reflected in the listing

#### Scenario: The delete confirmation is covered

- **WHEN** the suite presses the permanent-delete chord with confirmation at its default
- **THEN** it asserts a prompt appears and that dismissing it leaves the target in place

### Requirement: The four 7-iii surfaces are autorunnable
The desktop shell SHALL provide unattended autorun modes proving each new surface —
viewer, find panel, multi-rename dialog, and connection manager — end to end against a
fixture: drive the real command path, exercise the surface's primary loop, and report a
distinct success token. Success SHALL be derived from a fresh core re-query after the
driven actions, never from in-process UI state alone. Each mode SHALL exit non-zero
with a diagnostic when its assertions fail.

#### Scenario: Viewer autorun completes
- **WHEN** the shell launches with the viewer autorun mode against a fixture file
- **THEN** it opens the viewer via the real F3 command path, reads windows through the wire query, switches mode, closes, and prints the viewer success token

#### Scenario: Find autorun completes
- **WHEN** the shell launches with the find autorun mode against a fixture tree
- **THEN** it starts a find, polls to completion, jumps to a hit, verifies the pane cursor via a fresh query, and prints the find success token

#### Scenario: Multi-rename autorun completes
- **WHEN** the shell launches with the multi-rename autorun mode against a fixture selection
- **THEN** it previews, applies, waits for the job, verifies renamed entries via a fresh listing query, undoes, and prints the multi-rename success token

#### Scenario: Connections autorun completes
- **WHEN** the shell launches with the connections autorun mode
- **THEN** it saves, lists, and deletes a connection through the real dispatch path, exercises the TOFU prompt path structurally, verifies state via fresh queries, and prints the connections success token

### Requirement: UI performance is gated relatively against a recorded baseline
The repository SHALL carry a committed performance baseline recorded from the
acceptance autorun on a named host, including that host's provenance. CI SHALL compare
each acceptance run's reported percentiles against the baseline and fail when a
percentile regresses beyond a declared tolerance. This relative gate SHALL NOT replace
or alter the absolute-budget gate, which remains enforced only where timing is declared
trustworthy.

#### Scenario: Regression beyond tolerance fails CI
- **WHEN** an acceptance run reports a p95 frame or roundtrip time worse than the recorded baseline by more than the declared tolerance
- **THEN** the comparison fails the CI job and names the metric, baseline, observed value, and tolerance

#### Scenario: Baseline records its provenance
- **WHEN** the baseline file is read
- **THEN** it states the host it was recorded on and that its numbers come from a software rasteriser, so they are not mistaken for hardware evidence

#### Scenario: Absolute gate unchanged
- **WHEN** the relative comparison passes but the host has not declared trusted timing
- **THEN** absolute frame budgets remain reported-not-enforced, exactly as before this change

### Requirement: Viewer scrolling is measured from day one
The acceptance instrumentation SHALL include a viewer-scroll segment that reports frame
percentiles while scrolling a large fixture file through the viewer's windowed read
path, and the segment's results SHALL participate in the relative baseline comparison.

#### Scenario: Viewer scroll percentiles reported
- **WHEN** the viewer autorun mode runs its scroll segment on the large fixture
- **THEN** frame percentiles for the segment appear in the machine-readable result line and are compared against the baseline

### Requirement: Mouse and splitter acceptance observes durable product effects
The V2-b mouse-interaction product loop SHALL execute through the shipping desktop bridge and SHALL not treat handler invocation or CSS class changes as proof. Selection and tab activation MUST be verified by fresh core queries; split persistence MUST be verified from the settings store or a restarted shell.

#### Scenario: Mouse selection is product-loop proven
- **WHEN** the acceptance run applies Ctrl-click and Shift-click to fixture rows
- **THEN** fresh listing queries report exactly the expected selected rows and cursor

#### Scenario: Tab activation is product-loop proven
- **WHEN** the acceptance run clicks a background tab in the other pane
- **THEN** a fresh Workspace query reports that tab and pane active

#### Scenario: Split persistence is product-loop proven
- **WHEN** the acceptance run completes a resize and restarts with the same settings file
- **THEN** the restarted separator reports the stored split rather than the default

### Requirement: Live-chrome acceptance observes domain effects
Shell acceptance SHALL prove sort order from fixture rows, typed breadcrumb navigation, committed filter, exact displayed `WindowResult` count/rows, clear state, WebKit focus return, and local Location navigation. It SHALL assert the specified real-WebKit accessible structure. Placeholder rows, direct bridge/core inspection, a pane-chrome total, or presentation-only arrows/badges MUST NOT satisfy the gate.

#### Scenario: Chrome acceptance fails on a stub
- **WHEN** shell returns placeholders or controls do not mutate core-owned state
- **THEN** dedicated acceptance fails because expected fixture rows, ordering, paths, window counts, accessibility attributes, focus, or navigation effects are absent

### Requirement: Function-key-bar acceptance observes domain effects
Acceptance for the function-key bar SHALL observe durable product effects, not
presentation-only DOM changes. It SHALL prove that a bar button dispatches the
mapped core command (observed through the resulting core/session state or opened
surface) and that toggling visibility persists the `ui.fn_bar_hidden` setting
across a restart.

#### Scenario: Button dispatch is observed as a core effect
- **WHEN** acceptance clicks a file-command button on the fn-bar
- **THEN** the corresponding core command's effect is observed (opened surface or changed core state), not merely a style change

#### Scenario: Hidden preference is a durable, observed effect
- **WHEN** acceptance hides the bar and reloads settings
- **THEN** the persisted `ui.fn_bar_hidden = true` is observed in the settings store, and the bar is absent on relaunch

### Requirement: Acceptance proves context action command ordering
The desktop acceptance surface SHALL offer a bounded context-menu mode that uses a
fixture workspace and production shell orchestration to place a non-cursor row and run
at least one context action. Success MUST be based on the observed core cursor and
command effect or dispatch order, not on a frontend-only flag or printed placeholder.

#### Scenario: Acceptance targets before dispatch
- **WHEN** the context-menu acceptance mode selects an action for a non-cursor fixture row
- **THEN** it reports success only after proving the row became the core cursor before the action ran

### Requirement: Continuous discovery is proven through the desktop product loop

Desktop shell acceptance SHALL use deterministic socket-free child probes inside
the production composite discovery type and SHALL prove the continuous path from
both protocol snapshots through workspace worker, bounded cache,
`LocationsChanged` event bridge, `Query::DiscoveredLocations`, and the open
Locations menu. The run MUST begin without the target candidates, observe an
enriched extra DNS-SD candidate and a Publication Services computer appear
without executing a one-shot discover command or reopening the menu, prove both
advisory rows are inert, preserve the real SFTP prefill action, and print a
machine-readable success token only after those domain and rendered outcomes are
fresh-query verified.

#### Scenario: Broader candidates appear through the merged live path
- **WHEN** the networking autorun opens the Locations menu and deterministic child probes publish extra DNS-SD and Publication Services records on later browses
- **THEN** the still-open menu renders enriched and advisory rows after a locations-change event and the run succeeds without live multicast

#### Scenario: One backend failure preserves the other backend
- **WHEN** one deterministic child returns a typed protocol error beside successful records from the other child
- **THEN** the live menu keeps the successful rows and reports the partial error

#### Scenario: Advisory rows cannot fake success through actions
- **WHEN** acceptance confirms OS-mount and external-client advisory rows
- **THEN** no core command, navigation, save, mount, connection, or external launch occurs

#### Scenario: No-op merge or renderer cannot pass acceptance
- **WHEN** the composite merge, continuous worker, cache replacement, event forwarding, frontend re-query, enrichment, candidate rendering, or inert-action handling is disabled
- **THEN** the success token is absent and the bounded acceptance run fails

### Requirement: Idle query sampling precedes acceptance event injection
The scripted acceptance run SHALL finish its existing idle window-query samples
before starting its own watched-directory probe. The probe SHALL create and
remove the fixed acceptance file during the subsequent scroll/event phase, using
the real filesystem and core event path. The reported event count SHALL include
only invalidations received after that phase begins. Query and frame sample
counts, offsets, pacing, warm-up and performance thresholds SHALL remain unchanged.

#### Scenario: Startup time cannot move the probe into idle sampling
- **WHEN** desktop startup takes longer or shorter on the measured host
- **THEN** the probe starts only after the final idle query completes
- **AND** scrolling still measures frames while real probe events are delivered

#### Scenario: Startup events cannot satisfy event-phase evidence
- **WHEN** invalidations occurred before idle sampling but no event reaches the
  frontend during the scroll/event phase
- **THEN** acceptance fails its event assertion

#### Scenario: Ordinary desktop cannot trigger the probe
- **WHEN** the phase command is called outside the scroll/R2 acceptance mode
- **THEN** it refuses without creating or removing a file
- **AND** callers cannot provide a path or restart the one-shot probe

