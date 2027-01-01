# 0215. Write small Windows files locked in place, and check undo through open files

- **Status**: Accepted
- **Date**: 2026-12-23
- **Area**: Local Provider / Operations Engine / Undo / Windows
- **Related**: ADR-0012, ADR-0014, ADR-0116, ADR-0150, ADR-0186, ADR-0195, ADR-0197

## Context

With many small files, Windows spends its time on looking up names, not on bytes: opening a file or asking for a folder's attributes takes about 50 µs, whatever its size. The safe paths looked names up many times per file.

- A copy made a hidden sibling (ADR-0014), renamed it, then opened it again to record its proof.
- A guarded delete set the file aside under another name, wrote a marker, checked, and then deleted both.
- Undo checked every folder above a file before and after each step, one file at a time, and forced the journal to disk for every file.

Copying 5,000 small files took 3–5 s where `robocopy` took about 2.5–3 s, and undoing a copy of 2,000 files took 21 s.

## Decision

1. **Copies up to 256 KiB are written under their real name, locked.** The file is created with no sharing, set to delete itself when its handle closes, and marked hidden + system + temporary. Setting the final time and flags clears the mark and the self-deletion in the last step. Nobody can open half a file, and an error, a cancel or a killed process leaves nothing.
   - Only a power cut or system crash can leave a marked file. Recovery removes it only when the journal says that copy had started and not finished, and only when all three marks are still set.
   - This is used only for files that hold nothing but their bytes: no further streams (such as the mark of a downloaded file), extended attributes or encryption and, above 64 KiB, no compression or gaps. Windows' own copy makes the others, so nothing is lost. They, overwrites and `--verify` keep the hidden sibling of ADR-0014.
   - `--verify` and a speed limit read and write the bytes themselves. Such a copy gets the further streams too, but they are not read back, and extended attributes and encryption are not kept.
2. **A guarded delete or relocation acts on the open file whose proof was checked.** Nothing is set aside. When the entry cannot be opened that way or anything does not match, the earlier route decides.
3. **An open file is asked for its path once** instead of asking about every folder above it. If Windows reports exactly the path that was opened, no link or junction led there; the recorded proof names the drive. Any other answer takes the earlier route.
4. **Undo works on independent items side by side** (three at a time) and forces the journal to disk once per 64 items. After a crash, the items of an unfinished group are checked against the disk: an item found already undone counts as done.
5. **Windows Explorer is told about changes in bundles**, at most twice a second and once at the end, instead of once per file.
6. **Worker counts are measured, not derived from the processor count**: on NTFS, copying does best with 3 (many folders) or 4 (one folder), deleting with 3. Eight took twice as long. *(Copying: replaced by [ADR-0230](0230-copy-two-folders-at-a-time-and-learn-the-thread-count.md).)*

## Alternatives considered

- **A less safe setting, off by default.** Fast mode (ADR-0197) already exists. The gains here needed no weaker guarantee, so no setting was added.
- **More workers.** NTFS serialises changes to a folder and to its own log; beyond 3–4 the workers wait for each other.
- **Dropping the check of the folders above a file.** It guards against a junction swapped in between; asking the open file keeps the guarantee for one question instead of several.

## Consequences

### Positive

- Copies with undo match or beat `robocopy /MT:8` for small files. Undo is 3 to 20 times faster. Numbers: [`performance-plan.md`](../performance-plan.md) § 1.8.
- A file being copied is never visible under a second name.

### Negative

- After a power cut during a copy, one marked, incomplete file per worker can sit under a final name until Helm's recovery runs.
- After a crash during an undo, up to 64 items are looked at again.

### Neutral

- Linux and macOS keep their earlier routes; only the side-by-side undo and the grouped journal writes apply there.
- The proof format, the journal format and `helm-api` are unchanged.
