# Folder tree mockup walkthrough

These are proposed references, not application screenshots. The preview runs
locally with sample folders and settings. Open [the preview](folder-tree-preview.html)
and use the frame picker above the workspace. Reset frame restores its sample.

| ID | Screen | What to judge |
| --- | --- | --- |
| [F01](folder-tree-preview.html#F01) | Shared tree · Daylight | The left-edge column follows the active pane. The current folder has blue fill. The keyboard cursor has a brass outline. Click the right file pane to change the followed drive. |
| [F02](folder-tree-preview.html#F02) | Per-pane trees | Each tree sits immediately left of its own pane. Switching the active pane leaves the other tree’s root and current folder in place. |
| [F03](folder-tree-preview.html#F03) | Temporary tree · Alt+F10 | With the layout Off, the tree appears at the left edge with a tinted heading and a close button. Focus a row and press Esc or Tab to return to the file pane. Enter opens the folder and dismisses the column. |
| [F04](folder-tree-preview.html#F04) | In-pane tree · Ctrl+F8 | The tree takes the place of the left file list. The tab and breadcrumb stay visible. The mode strip identifies where Enter opens the cursor folder. |
| [F05](folder-tree-preview.html#F05) | Folder and location states | Compare not loaded, loading, slow, stalled, no subfolders, truncated, failed and unavailable. Check the archive and hidden ancestor cues and the Network state. Collapse `incoming` to clear the stalled load. |
| [F06](folder-tree-preview.html#F06) | Shared tree · Night Quickthorn | Compare the blue fill and brass outline in Night. Use the arrow keys to put the cursor on the followed folder and see both cues together. |
| [F07](folder-tree-preview.html#F07) | Per-pane trees · 960 × 720 | Both trees and lists fit. The filters move below their paths and the tables retain Name and Size. On a smaller review display the sample shrinks to fit the page width. |
| [F08](folder-tree-preview.html#F08) | Node actions and column resize | Compare Open, Open in other pane and Reload. The divider sits on the tree’s trailing edge. Drag it or focus it and use Left or Right. |
| [F09](folder-tree-preview.html#F09) | Settings · Appearance | Read the three layout choices and their explanation. The miniature updates with each choice. Reset to default selects Off. |

## Decisions for approval

1. **Current folder and cursor.** Use the workspace’s blue row fill for the
   followed folder and its brass outline for the tree cursor. Keep both when
   they land on the same row. This carries the distinction across from file lists.
2. **Temporary column.** Use the shared tree’s position and add a tinted
   “Temporary tree” heading, a close button and an Esc hint. The position stays
   familiar and the dismissal is visible to mouse and keyboard users.
3. **Narrow window.** Keep both trees in the per-pane layout at 960 × 720. Start
   each tree at 166 px in the reference, reduce its indentation, and give the
   file names room by keeping Name and Size visible.
4. **Settings placement.** Put the Folder tree row in Appearance, with a single
   miniature beside the choices. People can verify the layout before returning
   to their files.

**Approved by the user on 2026-12-05: all four decisions as recommended, frames
F01–F09 as drawn.** Recorded in `openspec/changes/archive/2026-12-05-folder-tree/design.md`
(§ Desktop reference).
