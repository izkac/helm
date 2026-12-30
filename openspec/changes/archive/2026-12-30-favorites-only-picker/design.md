## Context

The picker reads `Query::FolderSearch`. Core ranks folders and pairs separately: `rows` and `pairs` are two lists paged by the same offset, and `groups` is a summary of every group. No reply says "this group, then these entries", so each frontend draws folders, then pairs, then a block of groups. The desktop also shows a Recent heading only when suggestions are active, which is why favorites and recents run together.

Relevant limits: 10,000 favorites, 256 groups, 200 results per reply, and P1's rule that frontends hold windows rather than full lists.

Approved reference: `design/workspace-refresh/favorites-compact-preview.html`. It shows structure and behavior; it is not pixel evidence.

## Goals / Non-Goals

**Goals**
- The list opens with saved favorites and nothing else.
- One layout that works at 3, 30, 200 and 10,000 favorites.
- One ordering and folding model in core for desktop, terminal and CLI.

**Non-Goals**
- Nested groups, usage-based ordering, automatic grouping or automatic folding.
- Changes to Manage favorites, transfer-destination suggestions, or the favorites file format.
- Better filtering of what counts as a recent folder.

## Decisions

### 1. Core returns an outline; frontends do not assemble one

`FolderSearchArgs` gains `outline: bool`, default false and omitted when false. With it set, the reply carries:

```text
outline: {
  total,                      // positions in the whole outline
  initial,                    // position to highlight first, if any
  sections: [ { kind, id?, name?, offset, count, eligible, folded } ],   // all of them, at most 258
  items:    [ header(section) | folder(row index) | pair(pair index) ],  // this page only
}
```

`offset` and `len` then count outline positions, and `rows` and `pairs` hold exactly what this page's items point at. Because every section reports its own offset, a frontend can jump to a group it has not loaded.

*Alternatives:* grouping in each frontend fails as soon as a group crosses a page, and gives desktop and terminal separate rules. A new query would duplicate the resolve, revision and alias handling that `FolderSearch` already has.

A result chosen from an outline is resolved with the same query, so resolving must also find rows in the Not in favorites section even though the source is `favorites`.

### 2. `all` stays in the API and leaves the pickers

Scripts, the suggestion evaluation and existing tests use `all` and its ordering. Removing it buys nothing. The pickers simply stop offering it.

### 3. Typing: favorites first, then everything else under a divider

In the `favorites` outline with text, section one holds matching favorites and pairs ranked together by match class and then saved order, ignoring folds. Section two holds matching folders that are not favorites, in today's order: project places, learned and recent folders, open tabs, saved servers.

The designers disagreed here. Searching only favorites is quieter, but a folder the user forgot to save then looks as if it vanished. Keeping it in the list, below a named divider, answers that without mixing the two.

The mockup caps the second section at five. We do not cap it: with All gone, a sixth match such as a saved server would be unreachable. It is below the favorites and only appears while typing.

**First highlight.** It is the first favorite, except when favorites match only loosely (letters with gaps) and something below the divider matches directly. Then it is that direct match. Without this, typing the exact name of a recent folder could open an unrelated favorite.

### 4. Only the user folds groups

One proposal folded groups automatically above about 40 favorites. We rejected it: saving one more favorite would change the shape of the whole list. "Fold all" gives the same overview on request.

### 5. Folded groups live in their own small file

`<favorites file stem>-view.toml`, by default `data_dir()/hotlist-view.toml`, holds a version and at most 256 folded group IDs.

*Alternatives considered:*
- In the favorites file: would raise its version, so an older build could not read any favorites because a group was folded. It would also travel with export and import.
- In the health and identity sidecar: it rejects unknown fields, so adding one means a new version, and older builds would then stop recording health.
- In settings: opaque group IDs are not something a person can review or edit.

The file is read when the favorites store loads. Another running window sees a fold after it reloads favorites or restarts; folding is a view preference, so it does not need live syncing.

### 6. The second press of the picker's shortcut changes view

The order is Favorites, Recent, Open tabs, Project, Suggested. Recent is always second, so "Ctrl+D twice" always means recents, with or without a project. The rule follows the live argument-free binding of `hotlist.go`, not a hard-coded Ctrl+D. Text typed so far is kept. The hint line names the next view.

### 7. Project places and suggestions become views

They used to follow favorites in the empty All list. Listing them under Favorites would bring back the mixing this change removes. Their tabs appear only when there is something to show, as today, and typing in Favorites still finds them. A pending or invalid project file is reported in the Project view; an invalid one also marks the Project tab so it is not silent.

### 8. Rows are one line; details move to the detail line

Row: name, shortened path, then at most the alias, the quick key and a problem. Paths are shortened from the front so the parent that tells two `src` folders apart stays visible. A pair shows both paths on its one line, left first. The detail line shows the full path or both named sides, preset, open tab, and last-opened information. Accessible names keep the full information, because a screen reader has no detail line to glance at.

The transfer-destination suggestions share `.favorites-picker__row` styles. They keep their two-line rows, so the one-line row gets its own class.

### 9. The highlight skips open headings and stops on folded ones

Stopping on every heading would add a key press per group when moving through the list. A folded heading must be selectable, or the keyboard could not unfold it. Left on a favorite folds its group and lands on the heading.

In the terminal, Left and Right already choose a pair's side. That stays for pairs with a dynamic side; for every other row they fold.

### 10. Desktop keeps one bounded window while scrolling

The controller holds up to 200 positions around the viewport and reserves the full height for the rest. Selection is an ID plus a position. Page requests carry the expected revision; a refusal reloads around the selected ID. No row is animated.

## Risks / Trade-offs

- **People who use Ctrl+D for recents need one more key** → press it twice, or type; the hint line says so.
- **Someone expects the second Ctrl+D to close** → the user approved the change; Escape, Close and an outside click still close.
- **Project places are less visible before typing** → a tab appears, and typing finds them; called out in the user guide.
- **Shortened paths hide something that matters** → the detail line always has the full target, and Copy path is unchanged.
- **Large change to a well-tested dialog** → core and CLI land first with their own tests, then each frontend; existing picker tests are updated only where the approved behavior differs.

## Migration Plan

No data migration. Rolling back leaves an unused `hotlist-view.toml`.

## Open Questions

None that block implementation.
