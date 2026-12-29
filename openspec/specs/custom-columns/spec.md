# custom-columns Specification

## Purpose
Provides selectable built-in column sets (`default`, `media`, `permissions`, `git`) with lazy visible-window metadata that never blocks directory listing.

## Requirements

### Requirement: Tabs select built-in column sets with lazy visible-window enrichment
Quickthorn SHALL expose `view.column_set { set }` to select a tab's column set; sent without an argument it SHALL step to the next set (`default` → `media` → `permissions` → `git` → `default`). A tab without its own choice follows `ui.default_column_set`. Base listing fields (`Name`, `Ext`, `Size`, `Modified`) MUST publish without waiting for extra metadata. For `media` and `permissions`, each `ListWindow` answer SHALL carry `WindowResult.columns`, one cell per returned row:
- `media`: image dimensions and EXIF capture date, read from file headers in the background for the window's local image rows only; `pending` until read, and fields absent when the file does not have them (never invented zeros).
- `permissions`: attribute letters (`r`, `h`, `s`, `x`, `l`, `-` when unset) computed from the listing's own metadata with zero extra I/O.
- `git`: adds no cells; the Git status column and branch come from `vcs-git-status-badges` whenever `vcs.git` is on.

A finished read SHALL emit `Event::EnrichmentChanged { tab, generation }` for tabs whose current window still wants it; changing a tab's view mode or column set SHALL emit it too.

#### Scenario: Media column set hydrates image dimensions lazily for visible rows only
- **WHEN** a tab selects the `media` column set in a local directory with 500 images and queries a 30-row window
- **THEN** listing completes with zero image reads and background enrichment reads headers only for the window's image rows

#### Scenario: Permissions cells cost no reads
- **WHEN** a tab selects the `permissions` column set and queries a window
- **THEN** every non-parent row has attribute letters and no file is opened
