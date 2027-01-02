# 0232. Read large files straight into their copy

- **Status**: Accepted
- **Date**: 2027-01-02
- **Area**: Local files / Windows
- **Related**: ADR-0065, ADR-0116, ADR-0215, ADR-0231

## Context

One large file took Quickthorn longer than `robocopy`. Both use one thread for the bytes, and Windows makes a program that writes the ordinary way wait for the drive once about a gigabyte is unwritten. Quickthorn also opened the finished copy again to rename it and to record it for undo, and Windows pauses for 0.1–0.2 s on each such step while much of the file is unwritten.

## Decision

On Windows, a file of 16 MB or more on local solid-state drives is copied like this:

1. The staged file gets its full size, which reserves the space, and is mapped into memory in parts of 16 MB.
2. Up to 8 threads, shared by all copies that run, have Windows read the source straight into those parts.
3. Time and flags are set, the file is renamed and its undo record is taken through the one handle that created it.

Windows writes the pages to the drive on its own time. That leaves more of a finished copy in memory than before, so:

- All running copies together may take half of the free memory. Others are copied by `CopyFileExW`.
- A move between drives never uses it. Its source is deleted after the copy, and would be missing after a power cut. Only a real copy tells the provider that the source stays.

`CopyFileExW` also keeps files with named streams, extended attributes, encryption or compression, drives other than NTFS, hard disks, and everything after an error, so that Windows itself says what is wrong.

## Alternatives considered

- **Several threads with ordinary writes.** Slower than one: NTFS lets only one of them extend the written part of a file.
- **Writing around the Windows file cache.** On the drive sooner, but the user waits longer.
- **Writing the data out early in the background.** Holds the copy up in the same way.
- **Renaming early, or setting the time earlier.** The pause moves to the next step.

## Consequences

### Positive

- 4 GB takes 2.4 s instead of 13.5 s (`robocopy` 13.0 s), 2 GB takes 1.3 s instead of 3.0 s (2.8 s), and 1 GB 0.68 s instead of 0.79 s (0.76 s).
- A second copy does not wait for the first one's data.

### Negative

- The data is on the drive no sooner. After a power cut, more of a copy that had just finished can be missing (ADR-0116).
- The copy uses all processor cores for its short time.

### Neutral

- No Rust code touches the mapped memory; Windows fills it inside `ReadFile`. A drive that fails is an ordinary error.
- Copies with verification or a speed limit still stream the bytes.
- Numbers: [`performance-plan.md`](../performance-plan.md) § 1.12.
