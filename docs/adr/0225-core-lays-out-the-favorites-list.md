# 0225. Core lays out the favorites list, and its groups fold only by hand

- **Status**: Accepted
- **Date**: 2026-12-30
- **Area**: core navigation / favorites / desktop and terminal pickers
- **Related**: [Favorites-only picker archive](../../openspec/changes/archive/2026-12-30-favorites-only-picker/), ADR-0078, ADR-0120, ADR-0130, ADR-0135

## Context

The Ctrl+D picker listed favorites, recent folders, suggestions and project
places together, so a few favorites were lost among recents and 200 favorites
were a long scroll. Showing favorites alone, under group headings that fold,
needs headings, counts and page offsets that agree across desktop, terminal and
CLI while each frontend holds only one page (ADR-0120).

## Decision

Core returns the list already laid out. A folder search can ask for an outline:
all section headings with their positions and counts, plus the items of the
requested page. Offsets count outline positions. Frontends draw it and never
group, order or count favorites themselves.

The pickers open on favorites only. Recent, Open tabs, Project and Suggested are
separate views, and pressing the picker's own live shortcut again goes to the
next one; Recent is always second. Typing searches every favorite, folded or not,
and lists other matching folders below a **Not in favorites** divider.

Only the user folds a group; Quickthorn never folds one because of list size. Folded
group IDs live in a small machine-local file beside the favorites file
(`hotlist-view.toml`), not in the favorites file, its health sidecar or settings.
Losing that file only unfolds groups.

## Alternatives considered

- **Group in each frontend** — breaks when a group crosses a page and creates
  separate desktop and terminal rules; rejected.
- **Search only favorites while typing** — quieter, but an unsaved folder seems
  to have vanished; rejected for the named divider.
- **Fold groups automatically in long lists** — saving one more favorite would
  reshape the whole list; rejected in favor of "Fold all".
- **Store folds in the favorites file** — raises its version, so older builds
  could not read any favorites, and folds would travel with exports; rejected.
- **Remove the `all` source** — scripts and other callers use it; it stays in the
  API and only leaves the pickers.

## Consequences

### Positive

- One layout rule, provable through `quickthorn-cli`, shared by every frontend.
- A frontend can jump to a group it has not loaded.

### Negative

- A recent folder is one more key press away when nothing is typed.
- The second press of the shortcut no longer closes the picker; Escape does.

### Neutral

- Outline fields are off by default, so existing folder queries keep their output.
- Another running window sees a fold after it reloads favorites or restarts.

## References

- Archive: openspec/changes/archive/2026-12-30-favorites-only-picker/
- Specs: openspec/specs/folder-navigation/spec.md, openspec/specs/hotlist-store/spec.md
