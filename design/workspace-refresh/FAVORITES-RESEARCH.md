# Favorites and fast folder navigation: research

Checked September 10, 2026. This compares official documentation for established
commander-style and operating-system file managers, plus Quickthorn's implementation
and the supplied screenshot. It is not a market-share ranking, hands-on competitor
benchmark, or evidence that Quickthorn already outperforms these products. The proposed
experience is in [FAVORITES.md](FAVORITES.md).

## What established file managers do

| File manager | Documented approach | What Quickthorn should learn |
| --- | --- | --- |
| [Total Commander](https://www.ghisler.com/efaquser.htm) | Ctrl+D opens the directory hotlist; users can add/remove the current directory and create direct folder buttons in the toolbar. | Preserve Ctrl+D and make common folders reachable with the mouse. A familiar shortcut should not be the only discoverable entrance. |
| [Double Commander](https://doublecmd.github.io/doc/en/directoryhotlist.html) | A star above the pane, Ctrl+D, a menu, and directory-bar gestures open the hotlist. Entries support names, keyboard mnemonics, groups, ordering, a second-pane target, and import/export including Total Commander. | Adopt explicit pane access, editable names and order. Paired folders suit repeated source/destination work. Search should cross groups so organization does not add navigation steps. |
| [Directory Opus Favorites](https://docs.dopus.com/doku.php?id=basic_concepts:the_lister:navigation:favorites) | Favorites appear in a bookmarks-style bar, dropdown, or folder tree. Users can drag to add/reorder, rename, remove, and choose a branch when saving. | Provide one saved collection with several useful entrances. Separate quick navigation from management; a permanent bar is an optional accelerator. |
| [Windows File Explorer](https://support.microsoft.com/en-us/windows/experience/fileexplorer/file-explorer-in-windows) | Quick access exposes pinned folders in Home and the navigation pane. Folder context menus offer Pin/Unpin. | Make saving and finding saved folders visible. Preserve the distinction between user-pinned folders and automatic activity suggestions. |
| [macOS Finder sidebar](https://support.apple.com/guide/mac-help/customize-the-finder-sidebar-on-mac-mchl83c9e8b8/mac) and [Go to Folder](https://support.apple.com/en-euro/guide/mac-help/mchlp1236/mac) | Sidebar favorites support drag-and-drop organization. Go to Folder accepts paths, offers matching/recent suggestions, tolerates small spelling errors, and accepts a suggestion with Tab. | Bring saved names and direct path entry together. Users should not have to remember whether a destination was bookmarked or merely visited. |
| [KDE Dolphin](https://docs.kde.org/stable_kf6/en/dolphin/dolphin/panels.html) | Places is a persistent navigation panel; folders can be dragged into it, and entries can be edited or removed through their context menu. | Mouse discoverability matters. A permanent sidebar costs width in Quickthorn's split workspace, so it should not be the default solution. |
| [GNOME Files](https://help.gnome.org/gnome-help/nautilus-bookmarks-edit.html) | Add to Bookmarks is available from the current folder in the path bar. Bookmark names can differ from folder names; entries can be renamed, removed and reordered. | Put saving near the current path. Renaming a favorite must not rename the actual folder. |

These are positive documented capabilities. Omission from a row does not mean
that a competitor lacks a feature. Recommendations are Quickthorn design judgments,
especially where two panes change the space and targeting tradeoffs.

## Beyond a static bookmarks menu

[Directory Opus SmartFavorites](https://docs.dopus.com/doku.php?id=basic_concepts:the_lister:navigation:smartfavorites)
learns frequently used folders and displays them separately from manually saved
favorites. Quickthorn should preserve that separation: suggestions can change, but the
user's saved order should not move after every visit. Begin with recent folders;
frequency-based suggestions can follow if they improve measured task completion.

[Directory Opus aliases](https://docs.dopus.com/doku.php?id=basic_concepts:the_lister:navigation:aliases)
give long paths memorable short names. Quickthorn should let an optional alias such as
`quickthorn` find a favorite immediately, alongside label/path matching. Reusing aliases
in every command and file-operation form is a separate contract; the first version
should not quietly reinterpret arbitrary filenames.

Double Commander's documented second-pane target is especially relevant: save a
repeated source/destination pair once. This is established functionality, not a
Quickthorn invention. Quickthorn's opportunity is to make both destinations explicit and
restore them without unexpectedly replacing existing work.

## What Quickthorn has today

| Evidence | Observed behavior | Consequence |
| --- | --- | --- |
| Supplied September 10 screenshot | Centered Hotlist dialog, one entry, Add current / Cancel / Go footer; no search or management affordances. | Saving visually competes with navigation. Focus search and give the list most of the space. |
| [HotlistOverlay.tsx](../../apps/quickthorn-desktop/frontend/src/overlays/HotlistOverlay.tsx) | Arrow navigation and Enter work; clicking an entry immediately opens it. The dialog uses the generic modal shell. | Preserve these working paths. Do not claim users must click Go after clicking a row. Improve focus, filtering and placement. |
| [hotlist.ts](../../apps/quickthorn-desktop/frontend/src/overlays/hotlist.ts) | Queries all entries, adds the active path, and navigates by name through shared commands. | Keep the command gateway; add stable identity, explicit targets and bounded search results. |
| [Toolbar.tsx](../../apps/quickthorn-desktop/frontend/src/toolbar/Toolbar.tsx) | Locations, New folder, Quick view and Find files have visible buttons; Favorites does not. | Give Favorites a labeled entrance beside Locations. |
| [workspace/hotlist.rs](../../crates/quickthorn-core/src/workspace/hotlist.rs) | Entries are keyed by name. Add current derives the final path segment; adding an existing name overwrites its path in place. | `/work/client-a/src` and `/work/client-b/src` collide. This behavior is explicitly tested today; changing it requires a deliberate contract update. |
| [hotlist_store.rs](../../crates/quickthorn-core/src/hotlist_store.rs) and [hotlist-store spec](../../openspec/specs/hotlist-store/spec.md) | Versioned TOML preserves order; malformed input and failed saves preserve live state. Mutations reload before writing through a temporary file and rename. | Preserve error handling and migrate deliberately. Reload-before-save alone does not protect simultaneous writers. |
| [workspace-session spec](../../openspec/specs/workspace-session/spec.md) | Tabs have individual history. Local navigation failure preserves the current tab; remote navigation starts promptly and reports listing failure asynchronously. | Recent-folder suggestions need their own bounded model. Preserve the local/remote navigation distinction. |
| [Networking design](NETWORKING.md) | Locations owns drives, saved connections and network browsing, with planned stable connection identities. | Favorites should reference saved connections for deep folders, rather than introduce another connection manager. |

## Recommended position and proof

Build a **searchable, pane-aware folder picker**, with stable saved favorites,
visible GUI access, direct paths, recent folders and open-tab awareness. Its
advantage should be the whole journey: remember a fragment, see the exact folder,
choose the intended pane, and arrive without losing your place.

Evaluate it against today's Quickthorn dialog and representative competitor workflows:
opening a saved destination, distinguishing identical folder names, reaching a
forgotten recent folder, opening the other pane, and recovering a remote favorite.
Count inputs, wrong destinations and recovery success; measure latency separately.
Do not claim universal superiority from a feature list.

## Alternatives and boundaries

A default persistent sidebar reduces listing width. A bookmarks-only popup leaves
direct paths and forgotten destinations as separate tasks. One enormous command
palette mixes folders with unrelated commands. The proposed picker specializes
in folder navigation and shares its commands with existing entrances.

DEFERRED: automatic frequency ranking, a pinned favorites strip, folder pairs,
competitor imports, OS-wide launcher shortcuts, cross-device sync, and using
favorites as copy/move drop targets. They are useful follow-ons, but are not
necessary for the first complete navigation experience.

Product e2e: `notApplicable` — research and design only; no runtime behavior changed.
