# 0224. Undo identity belongs to one drive

- **Status**: Accepted
- **Date**: 2026-12-29
- **Area**: quickthorn-vfs (`mount`), quickthorn-ops (`undo`, `engine`)
- **Related**: ADR-0084, ADR-0150, ADR-0186

## Context

Every undo record carried one identity for all connected drives together. A drive
that is not NTFS cannot prove its identity (ADR-0150), so one FAT stick or mounted
disc image turned undo off on every drive. Steps made in that time were recorded
as not undoable for good. Connecting or removing another NTFS drive changed the
common identity too, and so did opening an archive or a remote connection.

## Decision

1. **A record keeps the identity of the drive its path is on.** A move between two
   drives keeps both.
2. **Undo compares it with the drive that serves the path now.** A drive without a
   proven identity never matches. The file checks of ADR-0150 are unchanged and
   still come after this one.
3. **A drive replaced while the program runs stays refused until a restart**, unless
   the first one comes back. Other drives are not affected.
4. **Older records stay valid while the same proven drives are there.** Their common
   identity is still calculated for that, now without the drives that cannot prove
   theirs, because no such record was ever made with one connected.
5. **The step list takes the state of the newest step from the same check as Undo.**

## Alternatives considered

- **Only leave unproven drives out of the common identity**: smaller, but an external
  NTFS drive would still block undo on the others each time it comes or goes.
- **Accept older records on any set of drives**: such a record does not say which
  drive it needs, so a replaced drive could not be told apart.

## Consequences

- A step on a drive that is not connected blocks the older steps behind it until the
  drive is back, because undo goes back in order.
- A record made by this version cannot be undone by 0.9.1 or older.
