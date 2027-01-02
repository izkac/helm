# 0231. Copy only the data of files with gaps

- **Status**: Accepted
- **Date**: 2027-01-02
- **Area**: Local files / Windows
- **Related**: ADR-0065, ADR-0215

## Context

Virtual disks, databases and some downloads are sparse files: large, with gaps that take no space on the drive. `CopyFileExW` and `robocopy` on Windows 10 write every gap out as zeros. A 4 GB file with 64 MB of data then takes 4 GB of writing and 4 GB of space. The flag that keeps gaps in `CopyFile2` does not exist on Windows 10.

## Decision

On Windows, between local drives, a file marked sparse with at least an eighth of it gaps is copied by asking NTFS which parts hold data, and reading and writing only those. The copy has the same gaps.

Everything else stays as it was: staged file and rename, undo, progress, cancel, time and flags. `CopyFileExW` still copies:

- files with named streams, extended attributes or encryption, because only Windows' own copy keeps those;
- links and files a cloud program keeps online, where a missing part does not mean zeros;
- files whose size changes meanwhile, and drives that refuse gaps.

## Alternatives considered

- **Look for zeros while reading.** Works for every file, but has to read all of it, and would change files that are full on purpose.
- **Writing around the Windows file cache.** On ordinary files the data is on the drive sooner, but the copy takes longer to finish for the user.

## Consequences

### Positive

- The file above copies in 0.2 s instead of 6.7 s (`robocopy` 10.3 s), and takes 65 MB instead of 4 GB.

### Negative

- Filling the gaps of the copy later needs space that the drive may no longer have, as with the original.
- Copies with verification or a speed limit, and copies to a server, still fill the gaps.

### Neutral

- NTFS also lists data that a program wrote but that is not on the drive yet, through a file handle or a memory mapping, so a fresh file is copied whole. This was measured before the decision.
- Numbers: [`performance-plan.md`](../performance-plan.md) § 1.11.
