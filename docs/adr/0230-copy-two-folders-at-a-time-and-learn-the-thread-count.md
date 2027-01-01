# 0230. Copy two folders at a time, and learn the thread count

- **Status**: Accepted
- **Date**: 2027-01-01
- **Area**: Operations Engine / Windows
- **Related**: ADR-0215 (replaces its item 6 for copying), ADR-0216

## Context

Copying 261,313 small files took about 160 s. Creating a file locks its folder inside NTFS, so threads that fill one folder mostly wait for each other. The plan listed the files folder by folder, so a batch of 4,096 files usually lay in one folder, and extra threads did not help.

The best thread count also depends on the computer: the drive, the processor and the antivirus program.

## Decision

1. **A large copy makes all its folders first**, then takes its files from two parts of the plan in turns, 2,048 at a time. Each batch then has work in two folders.
2. **A copy starts with 4 threads, or with 2 when a batch fills one folder.** These were the fastest counts measured.
3. **Long copies learn.** After about two seconds of work the engine tries one thread more and one fewer, and keeps a count only when it is at least 15 % faster. Short copies never pay for the trial.

## Alternatives considered

- **A thread count from the processor count.** Eight processors do not make 8 threads fast here; 5 and 6 were already slower than 4.
- **A setting.** People would have to measure it themselves, and the right value differs per drive.
- **Pack, copy the archive, unpack.** Unpacking creates the same files and takes longer than the copy.
- **More than two folders at a time.** Most of the files can lie in one folder, as in the measured data.

## Consequences

### Positive

- The measured copy takes about 137 s instead of 161 s, with undo and the journal unchanged.

### Negative

- Files no longer arrive folder by folder, and an interrupted copy can leave empty folders for files it did not reach.

### Neutral

- Numbers: [`performance-plan.md`](../performance-plan.md) § 1.10.
