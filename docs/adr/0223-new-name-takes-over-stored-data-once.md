# 0223. The new product name takes over stored data once

- **Status**: Accepted
- **Date**: 2026-12-29
- **Area**: quickthorn-platform (`previous_name`), quickthorn-core, packaging
- **Related**: ADR-0036, ADR-0218

## Context

The product was called Helm up to version 0.9.1. Other software already uses that
name, so the product became Quickthorn. People already had settings, favorites, a job queue and saved passwords under the old
name. Earlier ADRs and archived changes still say Helm.

## Decision

1. **The first start moves the old data and then uses only the new.** Files move
   (they are not copied) from the `helm` data folder to `quickthorn`. A marker
   file ends it for good. The queue moves first: Windows refuses that while Helm
   is running, and then nothing has changed and the program says to close Helm.
2. **A password moves when it is first used**: saved under the new name, read
   back, then deleted under the old one. No program can list the passwords it has
   saved, so there is no single moment for all of them.
3. **Notes in managed folders** (`.helm-lease.json`) are renamed when a folder is
   looked at. A drive may be offline on the first start, and a note that is not
   seen could cost a protected folder its protection.
4. **Hash inputs keep the old text** (`helm-local-…`, `helm-ops-…`). Nobody sees
   them, and changing one would make every saved Undo fail.
5. **Everything else changes without a fallback**: `HELM_*` variables, `.helm`
   project folders, hidden working files. Version 0.9 had been public for one day.
6. **Development builds never take data over**, so a test cannot move a person's
   real settings.
7. **The Windows installer keeps its upgrade code**, so it replaces Helm instead
   of installing beside it.

`scripts/rename-product.py` did the renaming and holds the list of names that
stay. Lines that must keep the old name say "previous name".

## Consequences

- Helm must be closed on the first start. Going back to Helm means starting with
  empty settings.
- Undo of files that Helm 0.9 had overwritten is not possible after the change;
  the hidden `.helm-undo-v1.*` copies stay where they are. Undo of copies, moves,
  renames and deletes still works.
- A Linux or macOS schedule set up by the Helm preview has to be removed by hand.
- Shell and Claude Code hooks that Helm installed call `helm-cli` and do nothing
  once it is gone. Setting up tool wiring again adds the new ones; the old block
  in a shell profile can be deleted.
