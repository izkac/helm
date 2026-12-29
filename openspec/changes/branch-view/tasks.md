## 1. Operation engine relative-root transfer

- [ ] 1.1 Add optional `preserve_relative_root` to `quickthorn-ops` Copy/Move requests with validation, intermediate directory creation, and undo receipts; verify with `cargo test -p quickthorn-ops` using `FakeVfs`.

## 2. Core Branch View mode and commands

- [ ] 2.1 Implement `PaneMode::BranchView` and cancellable recursive file walker with symlink-cycle protection, hidden-file filtering, unreadable-dir tracking, and soft-cap truncation in `quickthorn-core`; verify with `FakeVfs` unit tests.
- [ ] 2.2 Register `panel.branch_view_toggle` and `panel.branch_view_selected`, bind `Ctrl+B` and `Ctrl+Shift+B` in `default.toml`, ensure per-parent collision checks for `multi-rename` in Branch View, and update `quickthorn-api` / registry / keymap snapshots; verify `cargo test -p quickthorn-api` and `cargo test -p quickthorn-core`.

## 3. Headless CLI, Desktop, and TUI

- [ ] 3.1 Add `quickthorn-cli` Branch View workspace commands and end-to-end integration tests verifying flattened window queries, relative-path copy, and collision handling in `cargo test -p quickthorn-cli`.
- [ ] 3.2 Regenerate desktop API types, render Branch View chrome/relative paths and the Copy/Move "Keep relative folder structure" option in `apps/quickthorn-desktop`; verify Vitest tests, contrast gate, row-motion gate, and `vite build`.
- [ ] 3.3 Render Branch View indicator, relative paths, and `Ctrl+B` toggle in `apps/quickthorn-tui`; verify `cargo test -p quickthorn-tui`.
- [ ] 3.4 Update `docs/tc-migration.md`, `docs/user-guide.md`, and `docs/roadmap.md` (R11); verify workspace clippy, `cargo fmt --check`, and non-soak workspace tests pass.
