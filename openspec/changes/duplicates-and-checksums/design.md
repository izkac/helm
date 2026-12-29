## Context

See `proposal.md` — Why and `docs/roadmap.md` R8. `FindSession` (ADR-0041 / ADR-0118) already owns bounded virtual result windows, reusable criteria, and Feed-to-listbox overlays (ADR-0074). `quickthorn-ops` already handles streaming VFS reads, byte progress, cancellation, and atomic publish (ADR-0012).

## Goals / Non-Goals

**Goals:**
- Avoid reading file bytes unnecessarily during duplicate detection by filtering aggressively by file size and partial head/tail hashes before full streaming hashes (P1).
- Ensure finding duplicates NEVER deletes anything automatically; users inspect grouped results and decide whether to mark and delete via standard `F8` Trash / `Shift+Delete`.
- Support standard interoperable `.sfv`, `.md5`, and `.sha256` manifest formats with strict path containment on verification.

**Non-Goals:**
- Fuzzy / perceptual image similarity matching (strict byte-exact or name/size duplicate detection only).
- Cryptographic signing (PGP/minisign) or BLAKE3-only proprietary manifest formats in this change.
- Persistent workspace-wide hash index databases (hashes are computed on demand for the requested scope, matching ADR-0041's no-global-index rule).

## Decisions

1. **Three-stage duplicate pipeline: Size → Partial Hash → Full Streaming Hash.**
   - *Rationale:* Stage 1 walks the scope and discards all unique-size buckets immediately (zero file reads). Stage 2 hashes only the first 64 KiB + last 64 KiB of files sharing a size bucket > 1. Stage 3 computes full streaming SHA-256 only for files colliding in Stage 2. Cancellable between every file and chunk; reports scan vs hashing progress separately.
   - *Zero-byte files:* Optionally excluded or grouped cleanly via an explicit `include_empty: bool` option (default `false` to prevent noise).

2. **Duplicate group selection helpers only adjust pane selection marks.**
   - *Rationale:* Matches `docs/roadmap.md` R8 ("Finding duplicates does not authorize deletion"). After feeding grouped duplicate results to the listbox, commands like `select.duplicates_keep_oldest` / `select.duplicates_keep_newest` mark all-but-one member per group using recorded timestamps (refusing/skipping ambiguous ties when timestamps are equal or unknown unless `keep_first` is explicitly chosen).

3. **Checksum manifest safety on verification.**
   - *Rationale:* `.sfv`, `.md5`, and `.sha256` files come from untrusted sources. Parser tolerates both `LF` and `CRLF`, comments (`;` in `.sfv`), and `*` binary markers (`sha256sum` format), while rejecting absolute paths and `..` traversal segments as typed `InvalidPath` rows without reading outside the manifest's parent directory.

4. **CreateChecksum is undoable when creating new files; VerifyChecksum is read-only.**
   - *Rationale:* `CreateChecksum` writes through `atomic_publish` and honors `ConflictPolicy` (and global undo for newly created manifests). `VerifyChecksum` never mutates files and leaves the global undo slot untouched.

## Risks / Trade-offs

- [Hashing terabytes of same-size VM images takes time] → Streaming chunked reads with live byte progress and immediate cancellation keep the workspace responsive; Stage 2 partial hashing eliminates nearly all non-duplicates in O(1) I/O per file.
- [MD5 is cryptographically broken] → Support MD5 strictly for legacy file-integrity manifest compatibility (`.md5` files common in TC workflows), defaulting the UI creation dropdown to `SHA-256` and noting MD5 is for compatibility only.
