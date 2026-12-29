## Context

See `proposal.md` — Why and `docs/roadmap.md` R11. Quickthorn already supports a tab-level pane overlay mode for Find results (ADR-0074 / ADR-0117), stable `EntryId` reconciliation (ADR-0011 / ADR-0140), and bounded listing windows (ADR-0002). Branch View builds on the exact same pane-overlay architecture rather than inventing a second panel widget.

## Goals / Non-Goals

**Goals:**
- Keep Branch View non-blocking and bounded on deep/large trees (P1) with immediate cancellation.
- Make entry identity unambiguous when two subfolders contain files with identical basenames (e.g. `a/index.ts` and `b/index.ts`).
- Prevent silent overwrites when copying or moving colliding basenames out of Branch View.

**Non-Goals:**
- Watching every descendant directory recursively with live OS filesystem watchers (Branch View uses explicit `Ctrl+R` refresh plus post-operation reconciliation to avoid exhausting OS watch descriptors).
- Showing empty subdirectories as rows in Branch View (Branch View flattens files, matching Total Commander).
- Persisting Branch View mode across app restarts in `session.toml` (restarts restore the tab's underlying folder route cleanly).

## Decisions

1. **Branch View is a `PaneMode::BranchView` overlay on the tab (same family as `PaneMode::FindResults`).**
   - *Rationale:* Preserves the tab's underlying `PaneRoute`, history, and sort/filter ergonomics. Toggling `Ctrl+B` off returns instantly to the underlying directory without re-navigating from scratch.
   - *Alternative rejected:* Creating a synthetic `branch://` VFS provider would leak virtual paths into copy/move destinations, favorites, and undo receipts.

2. **Full `VPath` + `relative_path` identity per row.**
   - *Rationale:* Two files named `notes.txt` in `dir1/` and `dir2/` have distinct `VPath`s and distinct `EntryId`s. Core tracks their exact `VPath` for every operation (`F3`, `F4`, `F5`, `F6`, `F8`, `Ctrl+M`, `file.copy_path`), and rows expose `relative_path` so desktop/TUI display subfolder context clearly.

3. **Explicit collision handling vs relative-structure preservation on Copy/Move.**
   - *Rationale:* Default `F5`/`F6` copies files directly to the destination directory and routes any basename collision through `ConflictPolicy` (Ask/Overwrite/Skip/Fail). Checking `preserve_relative_paths` passes `preserve_relative_root = branch_root` to `quickthorn-ops`, recreating `<dest>/<relative_parent>/<basename>` atomically.

4. **Symlink loop protection and entry caps.**
   - *Rationale:* Recursive walk tracks visited directory identities (device/inode on Unix, volume/file-id on Windows, canonical VPath fallback on remote/FakeVfs) and never follows directory symlinks into cycles; respects hidden-file visibility toggle (`Ctrl+H`) and records unreadable subdirectories as a non-fatal notice count.

## Risks / Trade-offs

- [Branch View on a drive root (`C:\` or `/`) could enumerate millions of files] → Stream incrementally with visible scanned-file counter, allow instant cancel (`Esc` / `Ctrl+B`), and enforce a configurable soft cap with a clear "truncated" indicator rather than OOMing.
- [Multi-rename in Branch View spans multiple parent directories] → Collision checks in `multi-rename` must check destination uniqueness per parent directory (`parent_dir + new_basename`), not globally across unrelated folders.
