# keymap-customization Specification

## Purpose
Owns user-authored keybinding changes: the override file, how it layers over the shipped map,
the preset overlay, and the commands that edit it. `keymap` owns the shipped Total Commander
map and chord resolution; this capability owns everything a *user* changes about it, so that
rebinding never requires a code change and the shipped map stays snapshot-guarded (P3).

## Requirements

### Requirement: User keybinding overrides persist in their own file

Quickthorn SHALL persist user keybinding overrides in a TOML file named
`keymap.toml` at the platform data directory (the same root `settings.toml`
and `connections.toml` use), in the same `[[binding]]` format the shipped
keymap uses. Overrides SHALL be stored as overrides, never as a flattened copy
of the effective map, so that a binding the user did not touch continues to
follow the shipped default when that default changes.

A missing file SHALL NOT be an error — it means the user has no overrides.
Saves SHALL be atomic, so an interrupted write leaves the previous complete
file or the new one, never a partial one.

#### Scenario: Missing override file yields the shipped map

- **WHEN** no `keymap.toml` exists and the keymap is loaded
- **THEN** loading succeeds and every chord resolves exactly as the shipped
  default map resolves it

#### Scenario: Overrides survive a restart

- **WHEN** a chord is rebound and the process exits and reloads the keymap
- **THEN** the chord still resolves to the rebound command

#### Scenario: Only overrides are written

- **WHEN** one chord is rebound and `keymap.toml` is inspected
- **THEN** the file contains a binding for that chord and does not enumerate
  the bindings the user never changed

#### Scenario: Crash-safe save

- **WHEN** a save of the override file is interrupted
- **THEN** the previous complete file or the new complete file is on disk,
  never a partial one

### Requirement: User overrides resolve above every shipped layer

Keymap resolution SHALL compose layers in the order shipped default, then the
selected preset, then the frontend's variant layer, then the user's overrides,
with each later layer winning ties. A user override SHALL therefore beat a
preset binding and a terminal-variant binding for the same chord.

#### Scenario: User override beats the shipped default

- **WHEN** the user binds a chord that the shipped default binds to a
  different command
- **THEN** resolving that chord yields the user's command

#### Scenario: User override beats the selected preset

- **WHEN** a preset is active and the user binds a chord the preset also binds
- **THEN** resolving that chord yields the user's command

#### Scenario: Untouched chords keep resolving through the base layers

- **WHEN** the user has overridden one chord and a different chord is resolved
- **THEN** that other chord resolves through the shipped default exactly as
  before

### Requirement: A malformed override file fails loudly

Loading a malformed `keymap.toml` SHALL fail with a typed, actionable error
naming the offending binding — an unparseable chord, or a binding to a command
id that is not registered — rather than being silently ignored or silently
dropping the offending entry. Bindings that are silently discarded read to the
user as Quickthorn forgetting their configuration.

#### Scenario: Unparseable chord is rejected

- **WHEN** `keymap.toml` contains a binding whose chord cannot be parsed
- **THEN** loading fails with an error identifying the chord

#### Scenario: Binding to an unknown command is rejected

- **WHEN** `keymap.toml` binds a chord to a command id that is not registered
- **THEN** loading fails with an error naming the offending binding and the
  unknown command id

#### Scenario: Recovery does not require editing the file by hand

- **WHEN** the override file is malformed
- **THEN** the reset capability remains usable without first loading that file

### Requirement: Rebinding is a command that reports what it displaced

The system SHALL provide a command that binds a chord to a registered command
id, writing the result into the user's overrides. Binding a chord that is
already bound SHALL succeed rather than be refused, and the command SHALL
answer with the command ids that chord no longer reaches, so a caller can tell
the user what was displaced.

Deliberately moving a binding is the ordinary case; refusing it would make the
ordinary case a two-step operation.

#### Scenario: Rebinding an unused chord displaces nothing

- **WHEN** a chord with no existing binding is bound to a registered command
- **THEN** the command succeeds, the chord resolves to that command, and the
  reported displaced set is empty

#### Scenario: Rebinding an occupied chord reports the displacement

- **WHEN** a chord already bound to one command is bound to a different one
- **THEN** the command succeeds, the chord resolves to the new command, and
  the previously bound command id is reported as displaced

#### Scenario: An invalid chord earns a typed refusal

- **WHEN** a rebind is requested with a chord string that cannot be parsed
- **THEN** a typed error naming the chord is returned and no override is
  written

#### Scenario: An unknown command id earns a typed refusal

- **WHEN** a rebind is requested for a command id that is not registered
- **THEN** a typed error naming the command id is returned and no override is
  written

### Requirement: A chord can be unbound and overrides can be reset

The system SHALL provide a command that unbinds a chord, masking a binding
that a lower layer supplies, and a command that resets overrides — either one
named chord or all of them. An unbind SHALL persist, so that a masked chord
stays unbound across a restart rather than reverting to the shipped binding.

#### Scenario: Unbinding masks a shipped binding

- **WHEN** a chord bound by the shipped default map is unbound
- **THEN** resolving that chord yields no command and raises no error

#### Scenario: A mask survives a restart

- **WHEN** a chord is unbound and the keymap is reloaded in a new process
- **THEN** the chord still resolves to no command

#### Scenario: Resetting one chord restores its shipped binding

- **WHEN** a rebound chord is reset
- **THEN** it resolves to the command the shipped default binds it to

#### Scenario: Resetting everything clears all overrides

- **WHEN** reset is requested with no chord named
- **THEN** every chord resolves as it does with no override file present

### Requirement: A keymap preset is selectable and persisted

The system SHALL ship two selectable presets: `quickthorn-default`, the shipped
Total Commander-compatible map including Quickthorn's documented deviations, and
`vanilla-tc`, which restores the deviated chords to their Total Commander
meanings. The selection SHALL persist in the settings store and apply on the
next load.

Presets SHALL be data files layered like any other layer, not code branches.

#### Scenario: The default preset changes nothing

- **WHEN** the preset is `quickthorn-default`
- **THEN** every chord resolves exactly as the shipped default map resolves it

#### Scenario: The vanilla preset restores the deviated chords

- **WHEN** the preset is `vanilla-tc`
- **THEN** the chords Quickthorn documents as deviations resolve to their Total
  Commander commands instead of Quickthorn's

#### Scenario: The selection persists

- **WHEN** a preset is selected and the keymap is reloaded in a new process
- **THEN** that preset is still in effect

#### Scenario: An unknown preset name is refused

- **WHEN** a preset is selected by a name that does not ship
- **THEN** a typed error naming the unknown preset is returned and the
  previous selection is unchanged

### Requirement: Keymap customization is drivable headless

Every keymap capability above SHALL be reachable through `quickthorn-cli` without a
running desktop shell: listing every command with its live chords, rebinding,
unbinding, resetting, and selecting a preset. The listing SHALL be generated
from the keymap actually in effect, so it cannot drift from the bindings it
documents.

#### Scenario: The CLI lists commands with their live bindings

- **WHEN** `quickthorn-cli` lists the keymap after a chord has been rebound
- **THEN** the listing shows the rebound chord against its command, not the
  shipped default

#### Scenario: The CLI drives the full override lifecycle

- **WHEN** `quickthorn-cli` rebinds a chord, resolves it, resets it, and resolves it
  again
- **THEN** the first resolution yields the rebound command and the second
  yields the shipped default's command

### Requirement: Terminal consumes and recomposes its resolved keymap store
The terminal SHALL resolve `QUICKTHORN_KEYMAP_FILE` or the platform-default user keymap
once, compose from that shared store and attach it for mutations. It SHALL
compose successful rebind, unbind, reset and preset edits into the running
resolver and Commands/hints without requiring a restart. An explicit malformed
or unreadable file SHALL report its path and diagnostic rather than consume an
ambient store; a resolvable malformed store SHALL remain resettable.

#### Scenario: Isolated startup reads its configured override
- **WHEN** the terminal starts with a distinctive binding in `QUICKTHORN_KEYMAP_FILE`
- **THEN** the actual chord resolver and pane action follow that binding

#### Scenario: Explicit mask and reset affect the running process
- **WHEN** the terminal masks its inspection chord and then resets that override
- **THEN** the mask removes the entry binding and hint, and reset restores them without restarting

### Requirement: CLI keymap reads can select terminal composition
`quickthorn-cli keymap resolve`, `keymap list` and `keymap set` SHALL accept an optional
`--terminal` selector that includes the terminal variant before shared user overrides.
Existing flags, default non-terminal composition and output formats SHALL remain
compatible. Set/unset/reset SHALL continue to mutate only the isolated override
document, not a flattened composed map.

#### Scenario: Headless terminal override lifecycle
- **WHEN** CLI reads the terminal default, rebinds, masks, resets and reads after each write
- **THEN** the real Commands/ResolveChord results follow each persisted effect and the non-terminal F12 default remains unbound

### Requirement: Mutation validation uses the workspace composition variant
Core SHALL own an explicit process-local Base or Terminal workspace variant,
defaulting to Base. Terminal startup and CLI's terminal selector SHALL opt into
Terminal. Rebind displacement and prefix reachability SHALL use that same
default/preset/variant/user composition. The typed command signature and wire
API SHALL remain unchanged; frontend code SHALL NOT invent displaced IDs.

#### Scenario: Terminal rebind reports actual displaced intent
- **WHEN** F12 is rebound in a Terminal workspace with no user override
- **THEN** the result identifies `ui.pane_details_open` as displaced

#### Scenario: Terminal exact prefix refuses unreachable sequence
- **WHEN** a Terminal workspace binds `F12, Ctrl+U` while F12 already resolves
- **THEN** core refuses the sequence with its shadowing command and writes no override

#### Scenario: Base callers keep their existing validation
- **WHEN** desktop or CLI without `--terminal` creates a workspace
- **THEN** validation uses Base and F12 contributes no terminal displacement

### Requirement: Rebinding can carry validated arguments for binding-safe commands
The rebinding command SHALL accept optional arguments. Without arguments it SHALL behave exactly as before. With arguments, it SHALL accept them only for commands whose catalog metadata marks those arguments binding-safe, validate them against that shape, and persist the binding with its arguments in the user overrides file, where they survive restart and compose above every shipped layer. For `hotlist.go`, the favorite ID SHALL name a favorite in the loaded store at rebind time; an unknown ID or an unavailable store SHALL be refused with a typed error and no override written. A favorite binding's initial chord SHALL include Ctrl, Alt or Meta, or be a function key; subsequent strokes SHALL retain the existing sequence grammar after that safe prefix. Unmodified printable characters, and editing or navigation keys, SHALL be refused as the initial chord with a typed invalid-chord error. Unbinding and resetting SHALL treat argument-bearing bindings like any other chord.

#### Scenario: Favorite binding persists across restart
- **WHEN** `Alt+Shift+H` is bound to `hotlist.go` with favorite `Quickthorn`'s ID and the application restarts
- **THEN** the chord resolves to `hotlist.go` with that ID, and pressing it opens `Quickthorn` in the active pane's active tab

#### Scenario: Unknown favorite is refused at rebind time
- **WHEN** a favorite binding names an ID that is not in the loaded store
- **THEN** a typed unknown-favorite error is returned and the overrides file is unchanged

#### Scenario: Bare key is refused for a favorite
- **WHEN** a favorite binding is requested for the chord `H` or `Enter`
- **THEN** a typed invalid-chord error explains that favorite shortcuts need a modifier or a function key, and nothing is written

#### Scenario: Removing the shortcut restores the lower layer
- **WHEN** the user bound `F2` to a favorite and later resets that chord
- **THEN** the favorite binding is removed and `F2` resolves to whatever the shipped, preset or terminal layer supplies

### Requirement: Bindings to missing favorites stay bound and fail truthfully
Removing, migrating or failing to load a favorite SHALL NOT edit the user keymap overrides. A loaded binding whose favorite ID is not in the current store SHALL keep its chord: it SHALL NOT fall through to a lower layer's binding and SHALL NOT open the picker. Pressing it SHALL return a typed favorite-not-found error that names the chord, with no navigation. Listings SHALL mark such bindings as missing. When the store is unavailable, listings SHALL mark them as unavailable instead of missing. When a favorite needs repair, pressing its binding SHALL enter the same repair flow as activating that favorite elsewhere. Undoing a favorite's removal restores the same ID, so its binding SHALL work again without any keymap change.

#### Scenario: Removed favorite does not redirect the chord
- **WHEN** a favorite with a bound chord is removed and the chord is pressed
- **THEN** a typed favorite-not-found error names the chord, no pane navigates, no picker opens and no lower-layer command runs

#### Scenario: Undo reconnects the binding
- **WHEN** that favorite's removal is undone against the expected revision and the chord is pressed again
- **THEN** it opens the restored favorite

#### Scenario: Store failure is not reported as missing
- **WHEN** the favorites store fails to load
- **THEN** keymap listings mark favorite bindings unavailable with the store diagnostic, not missing

### Requirement: Favorite binding changes pass a conflict audit before commit
Before committing a favorite binding, core SHALL provide a read-only preview that reports: the commands and arguments the chord currently reaches in the desktop composition (shipped, then preset, then user) and in the terminal composition (shipped, then preset, then terminal, then user); any shorter bound prefix that would make the chord unreachable; and any overlap with that composition's live picker-scoped quick keys that belong to a different favorite (currently desktop `Alt+1`…`Alt+9`, terminal `Ctrl+1`…`Ctrl+9`). Frontends SHALL show a non-empty preview and require explicit confirmation before dispatching the rebind. A chord that the desktop host documents as intercepted by the operating system SHALL produce a warning in the preview. No chord family SHALL be reserved for favorites.

#### Scenario: Displacing a Total Commander default requires confirmation
- **WHEN** the user captures `Ctrl+F` for a favorite
- **THEN** the preview names quick filter as displaced in both compositions, and nothing is written until the user confirms

#### Scenario: Terminal-only displacement is visible
- **WHEN** the user captures `F2` for a favorite
- **THEN** the preview reports no desktop displacement but reports the terminal queue-panel binding as displaced

#### Scenario: Quick-key overlap is flagged
- **WHEN** the user captures `Alt+2` for favorite A while favorite B holds quick-key slot 2
- **THEN** the preview warns that inside the picker `Alt+2` opens B, while elsewhere it opens A

### Requirement: Argument-bearing bindings are listed and drivable headless
quickthorn-cli SHALL be able to rebind with arguments, preview a favorite binding's conflicts, and list every binding with its arguments and resolved target. A favorite binding SHALL list with its label and ID, or with its missing or unavailable state. The listing SHALL be generated from the keymap in effect. A rebind that displaces another argument-bearing binding SHALL report the displaced command together with its arguments.

#### Scenario: CLI drives a favorite binding lifecycle
- **WHEN** quickthorn-cli sets a favorite binding, lists the keymap, removes the favorite, lists again and resets the chord
- **THEN** the first listing shows the chord against `hotlist.go` with the favorite's label, the second marks it missing, and after the reset the chord resolves to its lower-layer binding or to nothing

#### Scenario: Displaced favorite binding is identified
- **WHEN** a chord bound to favorite A is rebound to favorite B
- **THEN** the rebind reports `hotlist.go` with favorite A's ID and label as displaced
