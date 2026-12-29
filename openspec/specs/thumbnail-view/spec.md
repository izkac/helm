# thumbnail-view Specification

## Purpose
Provides a bounded, cancellable, memory-cached thumbnail grid view mode (`Ctrl+Shift+F1`) with core-owned grid navigation and selection, entirely off the listing critical path.

## Requirements

### Requirement: Thumbnail view decodes visible images asynchronously with strict resource caps
Quickthorn SHALL expose `view.thumbnails_toggle` (`Ctrl+Shift+F1`) to switch the active tab between `Details` and `Thumbnails` view modes. In `Thumbnails` mode each `ListWindow` answer SHALL carry `WindowResult.thumbnails`: one state per returned row (`pending`, `ready { key, width, height }`, `unavailable` when decoding failed, or none for folders, the parent row, non-image files, files over the source-size cap and non-local locations). Decoding MUST run on background workers for the rows of the requested window only, MUST be limited to local providers, MUST enforce dimension, allocation and source-size caps on untrusted images, and MUST never panic core. Decoded thumbnails SHALL be kept in memory only, bounded by `ui.thumbnail_cache_max_mb`, and fetched by key with `Query::Thumbnail`. Non-image, corrupt, oversized or non-local files SHALL fall back to the bundled file-type icon. Cache keys SHALL name the file by its workspace path, so equal provider paths on different mounts never share a thumbnail. Find-result and Trash tabs SHALL always report `Details`, and a frontend that cannot draw a grid (the terminal UI) SHALL keep `Details` and say that Thumbnails view is a desktop feature. Changing `ui.thumbnail_size` or `ui.default_column_set` SHALL raise `Event::EnrichmentChanged` for every open tab the change affects.

#### Scenario: Thumbnail mode keeps listing non-blocking and falls back for corrupt images
- **WHEN** a tab switches to `Thumbnails` on a local directory with JPEG/PNG images and a corrupt `.png`
- **THEN** the listing renders immediately, valid images become `ready` with a bounded thumbnail, and the corrupt `.png` becomes `unavailable` without error or panic

#### Scenario: Navigation cancels pending thumbnail work
- **WHEN** thumbnail decodes are queued for `/photos` and the tab navigates to `/docs`
- **THEN** queued decodes for `/photos` are dropped, no further reads start for them, and no result publishes into `/docs`'s window

#### Scenario: Remote folders get icons, not decodes
- **WHEN** a tab in `Thumbnails` mode shows an SFTP or archive directory
- **THEN** no image is read and image rows carry no thumbnail state, so the panel shows their file-type icon

#### Scenario: Choose a view from a desktop folder pane
- **WHEN** the user opens the view picker beside the pane filter
- **THEN** the menu marks the current view and offers Details and Thumbnails for that tab
- **AND** choosing the current view leaves it unchanged
- **AND** tiles without a preview use scalable artwork at every thumbnail size

### Requirement: Grid keyboard navigation and selection stay core-owned
In `Thumbnails` mode, core SHALL keep the grid width each pane reports with `view.grid_columns { columns, pane? }` (clamped to 1..=64, default 4) and translate `cursor.up`/`cursor.down` and `select.range_up`/`select.range_down` by that width, and `cursor.left`/`cursor.right` and `select.range_left`/`select.range_right` by one, over the same `EntryId` selection contract as `Details` mode. In `Details` mode the Left/Right commands SHALL do nothing. Toggling the view mode MUST keep the cursor and selection.

#### Scenario: Down arrow advances by one grid row in core
- **WHEN** `Thumbnails` mode has `grid_columns = 4`, cursor is at index 1, and `cursor.down` runs
- **THEN** cursor moves to index 5

#### Scenario: Toggling between Details and Thumbnails preserves cursor and selection
- **WHEN** two files are selected, the cursor is on `photo.jpg`, and `view.thumbnails_toggle` runs twice
- **THEN** both selections and the cursor on `photo.jpg` remain in both modes
