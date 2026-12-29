# Find: useful parity, clearer workflow

Research checked September 9, 2026. Scope: upgrade the workspace-refresh design,
interactive preview and implementation plan first, as requested by the user.
These are proposed capabilities, not shipped Quickthorn features or measured speed wins.
The user's three Total Commander screenshots are the primary reference for its
General, Advanced and Load/Save tabs. This is a focused documentation comparison,
not hands-on testing of competitors or an exhaustive parity audit.

## What to borrow

| Reference | Useful documented behavior | Quickthorn decision |
| --- | --- | --- |
| Total Commander — supplied screenshots | Name/text matching, depth, selected scope, dates/age/size/attributes, archives, encodings, duplicates and named searches | Preserve familiar Alt+F7 and explicit Search; add the frequently useful criteria below. Keep expensive specialized searches separate. |
| [Directory Opus Find](https://docs.dopus.com/doku.php?id=basic_concepts:searching_and_filtering:find_files) | Reusable presets, multiple root folders, exclusion patterns that avoid entering unwanted folders, optional archive search | Add named searches, explicit multiple locations and early folder exclusions. |
| [Directory Opus Advanced Find](https://docs.dopus.com/doku.php?id=basic_concepts:searching_and_filtering:find_files:advanced_find) | Filters express more complex combinations of conditions | Start with understandable fields combined with AND, plus alternatives within name/exclusion fields. Defer a general nested rule builder. |
| [Double Commander Find](https://doublecmd.github.io/doc/en/findfiles.html) | Search selected folders or open tabs, exclude files/folders, negative content matching, encoding options, templates and viewer access | Add scope shortcuts, exclusions, “does not contain”, saved criteria and F3 inspection. Preserve precise full-path hit identity. |
| [Dolphin search](https://docs.kde.org/stable_kf6/en/dolphin/dolphin/quick-tips.html) | Current-folder search, file type/time filters, saved searches; indexed and non-indexed search paths have different scope | Offer approachable type and date controls. Always show actual submitted roots and whether results are partial. |
| [Finder criteria](https://support.apple.com/en-gb/guide/mac-help/mh15155/mac) | Combine criteria and save a search for reuse | Make applied criteria readable and reloadable without automatically scanning a remote drive. |
| [Everything searching](https://www.voidtools.com/support/everything/searching/) — search utility, not a file manager | Compact size/date/path operators, regex and fast narrowing; some documented syntax requires 1.5 | Add result refinement and stable sort, implemented over the core's full collected result set. Do not imply Quickthorn has an index or adopt a version-dependent query language wholesale. |

## Priority and boundary

| Priority | Capability | Why it earns space |
| --- | --- | --- |
| A — include in 8a | Saved and recent searches; load, save, delete and reset draft | Repeated tasks should not require reconstructing a form. Save criteria, not stale results. |
| A — include in 8a | Exclude file patterns; skip folder patterns; explicit include-hidden control | Removes backup/dependency noise and avoids needless directory reads. No silent default exclusions. |
| A — include in 8a | Current folder, both pane folders, selected folders, custom roots; retain depth | Search the intended places in one operation. Never make “everywhere” secretly include remote mounts. |
| A — include in 8a | Exact name / text-wildcards / regex; name versus relative path; separate name/content case flags | Makes matching predictable and removes ambiguity about which field an option affects. |
| A — include in 8a | Extension-based file types, inclusive size limits, modified date range and older-than | Answers common “recent document”, “large download” and “old backup” tasks without learning syntax. |
| A — include in 8a | Positive/negative/regex content rule; whole words; UTF-8; skip accounting | Makes text search useful without claiming unreadable files are negative matches. |
| A — include in 8a | Result refinement, stable sort, full-path inspection and optional bounded F3 text context | Find the relevant hit and understand it before leaving the search. |
| A — retain existing plan | Independent result height; stop/hide/discard; background status; pane-local Close results | Protects the user's place and tells the truth about search completion. |
| B — DEFERRED | Archive-member search and Office/PDF/EPUB extraction | Needs supported-format contracts, decompression/read limits and precise member actions. Finding an archive file is not searching inside it. |
| B — DEFERRED | Duplicate detection by content | Separate grouped-results workflow; size/name alone must never imply identical content. Requires bounded hashing and changed-file checks. |
| B — DEFERRED | UTF-16/legacy encodings and hex content search | Requires a shared decoder/binary contract. The first extension states UTF-8 instead of offering non-working encoding controls. |
| B — DEFERRED | Platform-specific attributes, tags, ratings and metadata plugins | Provider support varies; unknown attributes cannot mean false. Keep only portable existing entry kinds and explicit hidden semantics in this slice. |
| B — DEFERRED | Always-on indexing, Everything integration, fuzzy/semantic ranking | Separate cross-platform freshness, storage and performance decisions. No “instant” claim without measured evidence. |
| B — DEFERRED | Concurrent searches, following directory links, general Boolean rule trees, destructive batch actions in results | Each changes session, traversal or operation contracts substantially. Preserve one shared session and current fed-pane restrictions. |

## Where Quickthorn can improve the experience

The intended advantage is fewer ambiguities: results retain the **submitted**
criteria when the form changes; stopping retains explicitly partial hits;
skips explain what was not searched; and closing a result view restores the
underlying folder. These are design goals, not claims that no competitor does them.
The preview keeps the established refresh visual language and demonstrates
scope → search → refine → inspect → return in the same workspace.

## Evidence and limits

[find-preview.html](find-preview.html) and its adjacent JavaScript use a small,
fixed synthetic file set and in-memory presets. Every demonstrated input affects
that set; scenario controls also illustrate ready, failure and partial states.
No local disk, network, product settings or real clipboard is accessed. Relative
age examples use September 9, 2026 as their fixed fixture date. Browser regex and
word boundaries are illustrative; Rust's accepted syntax/Unicode contract wins
in production and must be described alongside the fields.

Product e2e: `notApplicable` — this change edits planning/design artifacts only.
The existing implementation remains pending; new production tasks and acceptance
scenarios are in [workspace-find-redesign](../../openspec/changes/archive/2026-09-30-workspace-find-redesign/tasks.md).
