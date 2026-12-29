# Developer tools plan

Updated: **2026-12-26**. Status: items 0–5 and 7 are delivered. Items 6, 8 and 9 are a proposed backlog; each has its own OpenSpec change, and none of them is committed scope.

## Origin

Three models (Astra 6.2, Gemini 4 Neon and Muse Wonder Full 1.0) brainstormed how
Quickthorn could serve software developers. Each wrote a proposal, then critiqued the
others and revised its own. They converged on the plan below. The owner confirmed
that SVN is in daily use, so SVN comes first among the remaining items.

## Product position

Quickthorn does not become a Git client or an IDE. It treats files as the primary
objects, and developer support takes three forms:

1. **Status over ordinary files.** Changes views and markers that leave normal
   browsing unaffected.
2. **History as read-only folders.** Older revisions open in a pane, where existing
   compare, view and copy tools work on them.
3. **A few whole-file actions.** Stage and unstage only, after read-only views have
   earned trust.

Commit graphs, rebasing, hunk staging, merge editors, and interactive commit/credential/conflict flows stay in external tools and the Command Dock/terminal. Quickthorn **does** launch installed external VCS GUI clients (starting with TortoiseGit and TortoiseSVN on Windows, via a shared shell-free detached runner) directly from context menus, `Ctrl+P`, keybindings, and `quickthorn-cli` so common actions (Commit, Pull/Update, Push, Show Log, Diff) take one gesture without turning Quickthorn into a VCS client.

## Technical decisions

These apply to every VCS item. [ADR-0162](adr/0162-run-optional-git-scans-in-the-workspace.md)
records the Git basis.

- **Use the installed executables.** Git uses NUL-delimited porcelain v2 output
  with optional locks disabled. SVN uses `--xml --non-interactive`. No embedded Git
  library and no libsvn. If revision reads prove too slow, measure
  `git cat-file --batch` before considering `gix`, and record the choice in an ADR.
- **Concrete providers.** Git and SVN keep separate code and settings. Share only
  wire types that both actually need.
- **Listing never waits for VCS.** Scans run in the background, are shared per
  worktree, carry a generation, and report pending, refreshing, stale or
  unavailable state explicitly. A blank marker never means "clean" by accident.
- **Every integration has its own off switch** under `[vcs]`, checked before any
  provider work, as the `vcs-git-changes` spec requires.
- **Watches are per directory.** The local provider does not watch recursively, so
  manual refresh remains part of every VCS view.
- **Directory Compare matches by name and modified time.** Revision trees must not
  invent timestamps; they compare by object identity or content instead.

## Backlog

Sizes are relative (S, M, L). The order is the proposed delivery order.

| # | Item | Size | Change | Depends on |
|---|------|------|--------|------------|
| 0 | Git Changes view | M | Shipped in 2.4.0 ([archive](../openspec/changes/archive/2026-12-03-vcs-git-changes/proposal.md)) | — |
| 1 | SVN Changes view with lock and externals visibility | M | Done, not yet released ([archive](../openspec/changes/archive/2026-12-04-vcs-svn-changes/proposal.md), [ADR-0167](adr/0167-run-svn-through-the-installed-client-with-an-explicit-server-check.md)) | — |
| 1b | Quick Git/SVN actions via external GUI clients (four-model joint design: Astra 6.3, Fable 5.2, Gemini 4 Neon, Muse Wonder Full 1.0) | M | Done ([archive](../openspec/changes/archive/2026-12-14-vcs-quick-actions/proposal.md), [ADR-0199](adr/0199-external-vcs-quick-actions-via-shared-process-runner.md)) | — |
| 1c | User commands (`commands.toml`), cross-platform Git/SVN presets & pinned toolbar actions (Phase 2 on shared `ProcessRunner` + Command Dock drawer) | M | Implemented (`user-commands-and-command-bar`) | 1b |
| 2 | Ignore-aware Find and jump to the matching line | M | Done, not yet released ([archive](../openspec/changes/archive/2026-12-05-find-ignore-rules-and-line-jump/proposal.md), [ADR-0171](adr/0171-find-git-ignore-and-line-jump.md)) | — |
| 3 | Git diffs and file history in Quick View | M | Done ([archive](../openspec/changes/archive/2026-12-15-git-quick-view-diff/proposal.md)) | 0 |
| 4 | Git status markers in ordinary panels | M | Done ([archive](../openspec/changes/archive/2026-12-04-git-status-badges/proposal.md)) | 0 |
| 5 | Open a Git revision as a read-only folder | L | Done ([archive](../openspec/changes/archive/2026-12-16-git-revision-browse/proposal.md)) | 0 |
| 6 | Follow a growing log in the viewer | M | [viewer-log-follow](../openspec/changes/viewer-log-follow/proposal.md) | — |
| 7 | Stage whole files and open sibling worktrees | M | Done ([archive](../openspec/changes/archive/2026-12-16-git-stage-and-worktrees/proposal.md)) | 0, ideally 3 |
| 8 | Compare two archives by content | S | [archive-content-compare](../openspec/changes/archive-content-compare/proposal.md) | — |
| 9 | JSON Lines records and link targets | M | [jsonl-viewer-and-link-targets](../openspec/changes/jsonl-viewer-and-link-targets/proposal.md) | — |

## Overlaps with other in-flight changes

- **`duplicates-and-checksums`** already proposes checksum creation and
  verification. Item 8 covers only archive comparison and does not duplicate it.
- Items 6 and 9 both add requirements to `internal-viewer`. They do not conflict,
  but whichever lands second rebases onto the other's archived spec.

## Rejected or deferred

- Built-in commit message editors, credential prompts/storage, rebase/merge editors, hunk staging, and commit graphs. Launching external GUI clients (TortoiseGit / TortoiseSVN) covers daily commit/pull/push/update/log/diff flows while keeping credentials and conflict resolution outside Quickthorn.
- Remote SVN repository browsing. Deferred until a concrete need appears; it
  would also need SVN credential support that does not exist today.
- SVN lock and unlock commands. Item 1 shows lock state; acting on it comes later.
- Docker and S3 providers, process and port views, built-in AI panels.
- Automatic project task discovery, because it turns repository text into runnable
  commands. Clickable `file:line` output from the Command Dock is the safer route.
