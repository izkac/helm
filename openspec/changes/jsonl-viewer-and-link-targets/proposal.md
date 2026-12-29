## Why

Structured logs and data dumps are often JSON Lines files of several gigabytes, and the viewer shows them as long raw lines. Separately, developers often need to know where a symbolic link or junction points, then go there. Properties shows the target, but going there is manual.

The two features are independent and can ship separately.

## What Changes

- **JSON Lines record view**: in the viewer, step through records one at a time with the current record pretty-printed and folded by level. Copy the path of a field (for example `request.headers.host`). Malformed records show as raw text with their parse error and do not affect neighbours.
- **Open link target opposite**: on a symbolic link, junction or mount point, open its target folder in the opposite pane with the target selected, while the active pane stays at the link. Broken, looping and inaccessible targets are reported, not followed.

## Capabilities

### Modified Capabilities

- `internal-viewer`: JSON Lines record mode with bounded parsing and field-path copy.
- `file-information`: open a link's target in the opposite pane.

## Impact

- `quickthorn-core` viewer session and workspace command; `quickthorn-platform` reparse-point target resolution on Windows.
- `quickthorn-api` additive viewer mode, record window and command (snapshot update).
- Desktop, TUI and `quickthorn-cli`; docs.
