## Why

Total Commander's Branch View (`Ctrl+B`, and `Ctrl+Shift+B` for selected folders) flattens a directory tree into a single live pane so users can sort, filter, rename, view, copy, move, or delete files across dozens of subfolders without running a search dialog first (`docs/roadmap.md` R11).

## What Changes

- **Branch View pane mode (`Ctrl+B` / `Ctrl+Shift+B`):** `panel.branch_view_toggle` flattens all descendant regular files under the active tab's current directory (and `panel.branch_view_selected` flattens only the currently selected subdirectories) into an overlay mode on that tab, preserving the tab's underlying folder route just like Find results (ADR-0074).
- **Bounded streaming walk with cancellation:** walks asynchronously off the UI thread, delivers incremental batches into a columnar listing table queried through bounded windows (P1), enforces symlink-loop protection, and cancels cleanly on exit, navigation, or refresh.
- **Relative-path identity and safe cross-directory operations:** every branch-view row carries its exact `VPath` and relative path from the branch root. Sorting, quick filter (`Ctrl+F`), `F3` View, `F4` Edit, `Ctrl+M` Multi-rename, `F8` Trash, and `F5`/`F6` Copy/Move work on branch-view entries. Copy/Move defaults to flat destination (routed through `ConflictPolicy` when duplicate basenames collide across subfolders) with an explicit `preserve_relative_paths: bool` option to recreate subfolder structure at the destination.
- **Clean exit and stale handling:** pressing `Ctrl+B` again (or navigating up/elsewhere) exits Branch View cleanly back to the underlying folder. Manual refresh (`Ctrl+R`) re-walks the branch; completed mutations reconcile surviving entries without dropping the whole view unnecessarily.

## Capabilities

### New Capabilities

- `branch-view`: Flattened recursive pane view (`Ctrl+B` / `Ctrl+Shift+B`) with bounded streaming enumeration, relative-path identity, and cross-directory file operation semantics.

### Modified Capabilities

- `file-panel`: render active Branch View mode badge, relative-path hint/column, streaming progress, and exit affordance without remounting or losing the tab's folder route.
- `operation-engine`: support optional `preserve_relative_paths` rooted at a supplied `base_root` for Copy/Move jobs submitted from flat multi-directory views.
- `keymap`: bind `Ctrl+B` to `panel.branch_view_toggle` and `Ctrl+Shift+B` to `panel.branch_view_selected`.
- `frontend-api`: additive Branch View pane-mode state, per-row `relative_path`, and `preserve_relative_paths` transfer option.

## Impact

- `crates/quickthorn-core`: `BranchViewSession` / pane mode reusing ADR-0074 overlay mechanics, `panel.branch_view_toggle`, `panel.branch_view_selected`, `default.toml` bindings, snapshots.
- `crates/quickthorn-ops`: `TransferRequest` optional `preserve_relative_root` for structured Copy/Move from branch view.
- `crates/quickthorn-api`: additive `PaneMode::BranchView`, row `relative_path`, and transfer request fields; snapshot updates.
- `apps/quickthorn-cli`, `apps/quickthorn-desktop`, `apps/quickthorn-tui`: CLI `branch` command/mode, desktop/TUI branch-view chrome, relative-path display, and Copy/Move "Keep relative folder structure" checkbox.
- Docs: update `docs/tc-migration.md`, `docs/user-guide.md`, and `docs/roadmap.md` (R11).
