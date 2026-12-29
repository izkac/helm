## Why

Developers watch build, test and server logs grow while they work. Quickthorn's viewer streams large files but shows a snapshot, so following a log means an editor or `tail -f` in a terminal.

## What Changes

- A **follow** mode in the viewer and Quick View keeps the end of a growing file in view. Scrolling up pauses following; returning to the end resumes it.
- Truncation and rotation are detected and reported; the viewer restarts at the new content instead of showing stale lines.
- A **line filter** shows only lines matching (or not matching) a bounded regular expression, over the streamed file, without loading it fully.
- The viewer opens files so that the writing process can keep writing, renaming and deleting them on Windows.

## Capabilities

### Modified Capabilities

- `internal-viewer`: follow mode, rotation handling, line filter and sharing-friendly opening.

## Impact

- `quickthorn-core` viewer session; `quickthorn-vfs` local reads use sharing flags on Windows.
- `quickthorn-api` additive follow and filter state and commands (snapshot update).
- Desktop, TUI and `quickthorn-cli view` controls; docs.
