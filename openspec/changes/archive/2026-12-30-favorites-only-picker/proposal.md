## Why

Ctrl+D opens a list that mixes saved favorites with recent folders. With three favorites and five recents, most of the list is not favorites, nothing marks where one ends and the other begins, and every row repeats labels such as "Favorite · Recent · Open in left tab". Rows take two lines, so about eight fit, and groups only appear as badge text and a separate block at the bottom. At 30 or 200 favorites the list is a long scroll with manual 50-row pages.

Three independent design proposals (compared in `design.md`) reached the same answer, and the user approved the interactive mockup `design/workspace-refresh/favorites-compact-preview.html` on December 30, 2026.

## What Changes

- Ctrl+D opens on **Favorites only**. Recent folders and open tabs are separate views in the same picker. The **All** view leaves the desktop and terminal pickers.
- Pressing the picker's own shortcut again inside the picker goes to the next view: Favorites, Recent, Open tabs, then Project and Suggested when they exist, then back. Today the second press closes the picker; Escape and Close still do.
- Favorites are **one line each**, listed under their group headings in saved order. Repeated source labels go away. A row shows an alias, a quick key or a recorded problem; everything else about the selected row is in the detail line.
- Groups **fold**. Only the user folds a group, and it stays folded after a restart. Left and Right fold and unfold; Ctrl+Up and Ctrl+Down jump between groups.
- Typing searches every favorite, folded or not, and lists them first. Folders that match but are not saved follow under a **Not in favorites** divider.
- The 50-row pager is replaced by continuous scrolling over bounded windows.
- **Add both panes as pair** moves into a menu beside Add current folder.
- The toolbar Favorites menu drops its Recent and Suggested sections and shows favorites and project places only.
- Core provides the grouped list, so desktop, terminal and `quickthorn-cli` show the same one. A new `hotlist.fold_groups` command folds groups.

Not changed: the favorites file and its version, the `all` source for scripts and existing callers, ranking inside `all`, transfer-destination suggestions, alias paths, quick keys, and the Manage favorites dialog.

## Capabilities

### New Capabilities

None.

### Modified Capabilities

- `folder-navigation`: grouped outline of a folder search, the Not in favorites section, and a quick-menu view without recents and suggestions.
- `hotlist-store`: folded groups are remembered in a small machine-local file beside the favorites file.
- `command-registry`: `hotlist.fold_groups`, and the picker shortcut's meaning inside the picker.
- `frontend-api`: additive outline request and response fields; two quick-menu section kinds removed.
- `desktop-overlays`: the picker's views, rows, folding, scrolling and actions; quick-menu contents.
- `quickthorn-tui`: the same list, views and folding in the terminal picker.

## Impact

- **Code:** `crates/quickthorn-api/src/favorites.rs`; `crates/quickthorn-core/src/workspace/folders.rs` and a new fold-state store; the command catalog; `apps/quickthorn-cli`; desktop `overlays/HotlistOverlay.tsx`, `folderPicker.ts`, `FavoritesQuickMenu.tsx`, `styles/favorites.css`; `apps/quickthorn-tui/src/favorites.rs`, `app.rs`, `quick_menu.rs`.
- **Behavior people will notice:** a recent folder is one more key away when nothing is typed; a second Ctrl+D no longer closes the picker; project places and suggestions are no longer listed under favorites before typing.
- **Compatibility:** outline fields are additive and off by default, so existing `query folders` output keeps its bytes. The quick menu no longer returns `recent` or `suggested` sections; both in-tree frontends change in the same commit.
- **Data:** one new file, `hotlist-view.toml`. Losing it only unfolds groups.
- **Docs:** user guide, running guide, Total Commander migration notes, favorites storage notes.

## Decision record

This change is recorded as ADR-0225 (docs/adr/0225-core-lays-out-the-favorites-list.md).
