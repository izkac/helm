# Find files on large drives

Design proposal · 17 December 2026 · [Try the interactive study](find-fast-preview.html)

The first priority is finding a file by name across a large folder or drive. Use the existing system index when it can help. Keep a fast, reliable folder search on every platform. Quickthorn would run no background indexing service.

The study uses eleven example files. Start with **File names** and choose **Check folders** to find a sixth file missing from the index. Try **File contents**, then **Combined** and **F3**. The study simulates results, saves one query in memory and describes pane actions. It never searches your computer. The example buttons above the dialog belong only to the study.

## What changes in the dialog

- **Alt+F7** opens Find with focus in **File name** for a new search. Keep **Containing text** visible alongside it. Either can stand alone. Together they mean both criteria must match. Search stays beside the inputs and becomes Stop during an explicit search.
- Show a single scope and its resolved path. Start with the current folder. Add **Current drive** on Windows and **Current volume** for eligible local mounts elsewhere. Preserve both panes, selected folders and custom roots. Make mount boundaries explicit before a volume scan. Keep the end of long paths visible and let keyboard users inspect and copy the full path.
- Keep results full width. Put less common criteria in **Filters** with a summary of active restrictions and a way to clear each. A drawer can cover part of the list temporarily. Keep the query and selected hit when it closes. Preserve name modes, content options, file types, depth, dates, size, archives, hidden files, Git and manual exclusions, and search method. Never exclude project folders silently.
- Use the existing saved-search store. Loading fills the draft. No automatic search, history write or indexing request. Keep recent searches opt-in. Show index troubleshooting only in method details or when the user explicitly requires an unavailable index.
- For names, show file, location, size and modified date as space allows. For text, show one row per file with its relative location, first matching line, highlight and line number. Keep the snippet bounded and transient. For negative matches show that the full file was checked. Distinguish **Filter results** from starting another search.
- In the form **Enter** searches. Down moves into results. In results **Enter** jumps, **F3** previews and **F4** edits. Keep View, Copy path, Show in pane, result sorting and Discard search accessible. Show in pane uses the collected search set. Hide irrelevant actions before the first result. Esc dismisses the innermost open surface first, then hides Find. Stop keeps results. Discard still requires confirmation. Preserve the existing TUI keymap.
- Keep source, progress and missing coverage visible in one status area. Give a per-root breakdown on demand. Distinguish no indexed matches, a completed scan with no matches, skipped items, a stopped search and a failure. A disabled or missing index is routine when folder search works.

## Choosing the filename search

Decide separately for each root in Rust. Never do a preliminary walk to estimate directory size.

| Situation | Proposed behavior |
| --- | --- |
| Typing a simple name on a covered drive | After roughly 180 ms and three literal characters, try a bounded preview only where the provider can cheaply stop. Check up to 200 candidates to fill the first 50 rows. Show that these are quick matches. Cancel old requests and suppress stale replies. |
| Short or broad patterns, expensive providers, mixed scopes | Wait for Enter. Never recursively scan or launch a command-line indexer on each keystroke. Permit instant refinement of the matches already collected. |
| Submitted eligible name search | In Auto, use a ready index for confirmed local roots. Validate every displayed hit with Quickthorn's matcher, scope, exclusions, permissions and fresh metadata, including link and junction ancestors. Keep results and verification queues bounded at the UI boundary. |
| Index absent, uncertain coverage, unsupported query, timeout or provider limit | In Auto, scan the affected root directly. Merge by native root and path, deduplicate partial answers, preserve focus and reconcile deleted entries. Show the source change. Use a short probe deadline. Respect explicit Index only and Folder scan choices. |
| Index responds normally and misses a recent file | Label results by source even at zero. Offer **Check folders** to rerun directly with the same criteria. Never describe an index answer as an exhaustive scan. Avoid surprising the user with a whole-drive scan just because a valid query returned zero. |
| Content, archives or remote paths | Use the appropriate provider directly. Search only mounted remote roots explicitly included by the user. Respect caps and cancellation. |

Quick matches are temporary. They must never replace a running session, write history, populate a pane or enable bulk actions. Commit a new query only after successful validation. Preserve the prior session when the draft is invalid. Keep actions tied to the selected hit, even during refinement, source changes or a late reply.

The existing [index decision](../../docs/adr/0166-use-os-name-indexers-as-an-optional-find-source.md) defaults to folder search. Recommend **Auto** for new desktop setups after testing. Preserve explicit choices, treat ambiguous legacy settings conservatively and offer existing users a one-time choice. Document the revised default and preview access in a successor decision before implementation. Preserve script behavior.

| Platform | Existing name accelerator | Fallback work |
| --- | --- | --- |
| Windows | [Everything](https://www.voidtools.com/support/everything/indexes/) via the existing IPC adapter | Use directory enumeration metadata. Keep the existing elevated NTFS option separate. No elevation prompt or required installation. |
| macOS | Spotlight via mdfind | Account for [excluded locations](https://support.apple.com/guide/mac-help/prevent-spotlight-searches-specific-folders-mchl1bb43b84/mac). Defer extra metadata calls for rejected names. |
| Linux | [plocate](https://manpages.debian.org/bookworm/plocate/plocate.1.en.html) or mlocate | Report database age and known exclusions. Defer metadata where the filesystem provides entry types. |

On Unix, [directory entry metadata can require a system call](https://doc.rust-lang.org/std/fs/struct.DirEntry.html#method.metadata). Prototype a Find-specific lightweight enumeration path in the local provider. Reject by cheap name and type checks first. Still descend into eligible nonmatching folders. Fetch missing types and all metadata needed for correctness. Count system calls and compare results with the existing walk before enabling it. Keep native paths and existing case rules.

## Searching file contents

Start on Enter. Narrow by folder, name, type, exclusions and metadata before opening files. Preserve the [current compiled matcher](../../crates/quickthorn-core/src/find/content.rs), binary probe, chunk boundaries, line positions, UTF-8 skip reporting and archive protections. Reuse read and overlap storage per worker. Avoid allocating and copying a fresh overlap window on every chunk. Test a fast newline scan. End a positive search after the first valid hit and the binary check. A negative hit always needs a successful full text read.

Do not use a system word index to eliminate files from a substring or regex search. Other extractors can miss punctuation, identifier fragments or unindexed documents. Keep text search over file bytes distinct from future PDF or Office extraction. Consider an opt-in [trigram candidate index](https://swtch.com/~rsc/regexp/regexp4.html) for selected projects only if repeated-search measurements justify maintenance, privacy and storage costs. Verify candidates against the files. Scan changed, unindexed or uncertain files and fall back for unsupported queries.

## Getting the first useful row on screen

The [walker](../../crates/quickthorn-core/src/find/engine.rs) already runs up to eight workers. Its publish step waits for outstanding scans in the next directory. One slow file can hide ready hits and delay discovery of more work. Start by publishing completed prefixes and scheduling child enumeration independently with bounded lookahead. Keep deterministic breadth-first order and stable hit IDs for committed results. Measure the remaining delay before proposing a separate out-of-order preview.

The [desktop controller](../../apps/quickthorn-desktop/frontend/src/overlays/find.ts) fetches immediately and polls active searches every 250 ms. Signal the first ready batch promptly, coalesce subsequent notifications and request only the visible window. Retain slower background polling as a fallback. Check cancellation between candidate batches and file chunks. Ignore late replies by session and generation. Limit concurrent reads on slow volumes and shares.

## Evidence and rollout

A Windows release CLI sample over the repository's crates directory on 17 December 2026 covered 1,260 entries. Five interleaved runs per query followed initial warm-up. Folder search was forced with `--index off` and output limited to one row. Times include process startup and completion. They do not measure desktop latency, drive-wide speed or any proposed improvement.

| Query | Matching files | Content opens | Median |
| --- | ---: | ---: | ---: |
| Name `engine.rs` | 3 | 0 | 77 ms |
| `*.rs` containing `FIND_CONTENT_SCAN_LIMIT_BYTES` | 3 | 1,035 | 116 ms |
| `*.rs` containing an absent literal | 0 | 1,035 | 115 ms |

1. Establish baseline tests through quickthorn-cli and the desktop on Windows, macOS and Linux. Compare cold and warm runs on 100k and 1M paths, a deep tree, a wide folder, a network share, many small files and one large early file. Include rare, broad, missing and mixed-case queries. Record median and p95 to first verified row, first page, completion and Stop, plus opens, metadata calls, bytes, CPU and peak memory.
2. Ship the compact dialog, explicit scope, source labels and folder verification using existing search methods first. Verify keyboard operation, narrow layouts, focus and truthful zero-result states. Test stale indexes, permission errors, mount boundaries, syntax errors, cancellation and mixed sources.
3. Enable bounded previews and automatic routing after the platform tests. Initial target for a selective warm indexed query on a local SSD is p95 under 200 ms from dispatch to first verified row, measured separately from typing delay. No full walk on a keystroke. Verify exact result and skip parity against direct scans for every completed fallback on a fixed fixture.
4. Tune the folder walker and content path independently. Prove fewer metadata calls and allocations with counting tests. Keep timing gates in benchmarks. Check CLI, desktop and TUI behavior before any shared API change ships.
