## Why

Developers compare build artifacts: yesterday's release ZIP against today's, or a packaged archive against the folder it was built from. Timestamps inside archives differ on every build, so a metadata comparison marks everything. Directory Sync already compares archive contents byte for byte, but only after the user opens each archive in a pane and sets the right options.

## What Changes

- A **Compare archives by content** command takes two selected archives, or an archive and a folder, and starts a Directory Sync comparison of their contents with content comparison on and dates ignored.
- Members Quickthorn cannot read (encrypted, unsupported compression) are reported as unverified, never as equal.
- The comparison is read-only. Applying a sync plan from it follows the existing preview rules, and archive targets stay read-only where the archive provider is read-only.

Checksum manifests are covered by the separate `duplicates-and-checksums` change.

## Capabilities

### Modified Capabilities

- `directory-sync`: start a content comparison directly from two archives or an archive and a folder; report unverified members.

## Impact

- `quickthorn-core` command that resolves archive roots and calls `sync.start`; archive provider error classification.
- `quickthorn-api` additive command and unverified classification (snapshot update).
- Desktop, TUI and `quickthorn-cli sync` entry; docs.
