# Managed folders plan

Updated: **2026-12-03**. Status: **proposed backlog**. Each increment has its own
OpenSpec change; none of them is committed scope.

## Origin

Three models (Astra 6.2, Gemini 4 Neon and Muse Wonder Full 1.0) surveyed a real
developer machine and brainstormed in two rounds. Round one designed a personal setup;
round two turned it into a Quickthorn feature for any user, OS and toolchain. This page records
where they converged and how their disagreements were settled.

The problem they found on the machine:

- Temporary work has no agreed place. Coding agents, test runners and people invent
  folders at drive roots (`tmp`, `Temp`, `jest-tmp`, `XXX`), often twice, on two drives.
- Temporary folders have no expiry and no record of why they exist, so nobody dares to
  delete them. Valuable files sit next to junk.
- Git worktrees live in four places with no owner. Build outputs are shared or duplicated.
- Disks run out mid-build.

## Product position

Quickthorn does not become a disk cleaner, a daemon or an agent runner. It manages only the
folders a user has explicitly placed under its care, and it treats them as ordinary
folders that open in a pane.

1. **Organise by lifetime, not by tool.** A folder is temporary output, scratch,
   evidence, cache or checkout. The tool that made it matters less than how long it
   should live.
2. **Every managed folder can say why it exists.** A small open lease file records the
   kind, producer, reason and retention.
3. **Report first, quarantine second, delete last.** Cleanup is a reviewed plan, carried
   out as undoable queue jobs. Permanent deletion is always a separate, explicit step.

## Concepts

| Concept | What it is | Data or code |
| ------- | ---------- | ------------ |
| Root | A user-chosen local folder with a stable id and a mode: `observe` (report on what is there) or `allocate` (Quickthorn creates folders in it). Roots must not overlap and must not be a volume root. | Data |
| Kind | A lifetime class with default retention and allowed actions. Built in: `tmp` 1 day, `scratch` 7 days, `worktree` 14 days, `evidence` 30 days, `cache` no age expiry. Users can add kinds. | Data |
| Lease | `.quickthorn-lease.json` in a managed folder: why it exists and how long to keep it. | Data (open format) |
| Profile | A data file that maps one tool's outputs and environment variables to roots and kinds (cargo, jest, playwright, uv, gradle, a new agent CLI). | Data |
| Pin | Protects a folder until explicitly unpinned. | Data |
| Plan | A saved list of exact folders, the action for each, the reasons and the expected space, tied to the config revision that produced it. | Derived |
| Quarantine | A hidden folder on the same volume inside the root. Moving there is instant and can be undone. It frees no space until purged. | Derived |
| Safety checks | Confinement, links, pins, live processes, open files, Git state. | Code only |

## Configuration

Files live in Quickthorn's data directory beside `settings.toml`, with committed `.example`
files and a schema next to each loader. Every file has `version = 1`; unknown keys and
malformed files are rejected before any action.

| Scope | File | Holds |
| ----- | ---- | ----- |
| Built in | code and bundled profiles | Kinds, default retention, profiles. **No roots.** |
| User (portable) | `managed.toml` | Root ids, kinds, policy, selected profiles, pins |
| Machine (not synced) | `managed.local.toml` | Root id → path on this machine |
| User profiles | `profiles/<id>.toml` | Replace or add profiles by id |
| Project | `<repo>/.quickthorn/managed.toml` | Labels for folders inside the project |
| Folder | `.quickthorn-lease.json` | One folder's claim |

A root id with no path on this machine is dormant, not an error, so one `managed.toml`
works on a Windows desktop and a Linux laptop.

**Lower scopes can only add protection.** A project file or a lease can label a folder,
lengthen retention up to the policy limit, or pin. It can never shorten retention,
enroll a root, authorise a move, set environment variables or name a program. A cloned
repository can at most make Quickthorn *report* on folders inside itself. Project files reuse
the `project-places` rules: nearest file only, repo-relative literal paths, no `..`, no
links, bounded size. The report shows which file every effective rule came from.

A Linux user with Python and Node, no Cargo:

```toml
# managed.toml
version = 1
profiles = ["uv", "pnpm", "playwright"]

[[root]]
id = "scratch"
mode = "allocate"

[[root]]
id = "downloads"
mode = "observe"
kind = "scratch"
action = "report"

# managed.local.toml
# [paths]
# scratch = "~/scratch"
# downloads = "~/Downloads"
```

The owner's Windows machine uses the same shape, with `managed.local.toml` mapping
`scratch = 'C:\Dev\run'`, `caches = 'C:\Dev\cache'`, and profiles
`["cargo", "sccache", "jest", "playwright", "pnpm", "uv"]`.

## Extending Quickthorn without code

A profile is one data file. Adding a new ecosystem needs no Quickthorn release:

```toml
version = 1
id = "gradle"
detect = ["build.gradle", "build.gradle.kts"]

[env]
GRADLE_USER_HOME = "{caches}/gradle"

[[folder]]
path = ".gradle"
kind = "cache"
```

- Templates use a fixed vocabulary: `{scratch}`, `{caches}`, `{tmp}`, `{repo}`,
  `{worktree_hash}`. The hash is how Cargo gets one `CARGO_TARGET_DIR` per worktree from
  data alone, which avoids the corrupted builds a shared target folder causes.
- Profiles label folders and set environment values. They never name a program or a
  hook. Pruning a cache with its own tool (for example `cargo sweep`) belongs in user
  commands (`commands.toml`), which are user-only.
- No code plugins. The only code extension points are internal probe traits in
  `quickthorn-platform` (process, open file, VCS), reviewed under P4 and never user-loadable.

## Safety checks

Checked when the plan is made and again, under a lock, right before each move. No
setting can switch them off; config may only add `never_touch` patterns.

1. The folder is a direct child of a root on the expected volume, reached without links.
   No junctions, symlinks or mount crossings anywhere on the path or inside it.
2. Not pinned by the user, a `.keep` file or the lease.
3. The lease is valid, a supported version, and its recorded path matches its location.
   A copied lease grants nothing; a missing lease means report only.
4. No live process is recorded in the lease (PID plus start time) or has its working
   directory or executable inside the folder.
5. No open files. On Windows a failed rename proves this. On Linux and macOS a rename
   succeeds over open files, so the plan reports the check as `best_effort` there.
6. Git: dirty, unmerged, unpushed or detached-unreachable worktrees are never moved.
   Quickthorn reports worktrees; it does not remove them.

Anything that cannot be checked stays visible in the report with its reason. Quickthorn never
kills processes; it lists the ones holding files.

## The lease format

An open, versioned JSON format that any tool or agent can write without Quickthorn installed.
A JSON Schema ships in `docs/`.

```json
{
  "schema": "quickthorn.lease/v1",
  "kind": "scratch",
  "producer": "pytest",
  "created": "2026-12-03T08:00:00Z",
  "retainUntil": "2026-12-10T08:00:00Z",
  "reason": "Parser regression repro",
  "path": "/home/ada/scratch/20261203-parser",
  "session": "a91f",
  "pid": 14820,
  "pidStarted": "2026-12-03T07:59:58Z",
  "ended": null,
  "pin": false
}
```

- Required: `schema`, `kind`, `producer`, `created`. Everything else is optional.
- Unknown fields are ignored and preserved. A newer schema version, a mistyped safety
  field or duplicate keys block cleanup.
- `retainUntil` is clamped between the kind's default retention and the policy limit. A producer's `pin` is honoured and
  flagged in reports, so over-pinning is visible.
- Existing folders get a lease only through an explicit `adopt` with a chosen kind.
  Quickthorn never assigns an expiry to work whose owner is unknown.

## Surfaces

`quickthorn-cli managed` drives everything (P2); desktop and TUI are thin views over the same
core.

| Command | Does |
| ------- | ---- |
| `report [--json]` | Inventory per root: size, kind, age, retention, owner, verdict and reasons |
| `plan [--out plan.json]` | Proposed actions with reasons. Changes nothing |
| `apply <plan>` | Rechecks everything and quarantines through the operation queue; undoable |
| `restore`, `purge` | Undo a quarantine; permanently delete quarantined folders (explicit) |
| `new <kind> --why …` | Create a folder with its lease and print the path |
| `env --shell pwsh\|bash\|zsh\|fish\|json` | Session folder plus profile environment for a shell or agent |
| `exec -- <argv>` | Run a command with its own session folder; Quickthorn records the exit and kills only its own child tree (Windows job object, POSIX process group) |
| `pin`, `unpin`, `adopt`, `close` | Protect, release, backfill a lease, mark a run finished |
| `config show\|validate\|add-root\|remove-root\|set\|add-kind\|remove-kind` | Change configuration without editing files; `--json`, and `--dry-run` on every write |
| `describe --json`, `profiles list\|enable\|disable` | Plain-language description of every setting; turn tools on and off |
| `schedule print\|install\|remove` | User-level Task Scheduler, launchd or systemd timer. Only on request |

Desktop and TUI get a **Managed folders** view: reclaimable, active, blocked, worktrees
and caches, with Enter to open, pin, and plan → quarantine through the queue. No TC
binding changes.

Settings follow [settings-ux.md](settings-ux.md) in full: a guided *Add a managed
location* flow with a preview, plain words instead of root/kind/lease, inline validation
with a fix, and labels shared with `describe --json`. LLM agents configure Quickthorn for a
person through `quickthorn-cli` as described in [agent-settings-guide.md](agent-settings-guide.md).

**No daemon.** The scheduled job runs `managed plan` and writes a report; the next Quickthorn
launch shows "N folders ready to quarantine". Unattended quarantine is opt-in per root
and applies only to closed leases (`ended` set) that pass every check. Scheduled purge
is opt-in per root and off by default.

## Agents and shells

Nothing in core is specific to one agent.

1. **`quickthorn-cli` on the path:** run `quickthorn-cli managed env` at session start, or wrap the
   command with `quickthorn-cli managed exec`. `TMP`, `TEMP` and `TMPDIR` point to the session
   folder; profile variables are set.
2. **Variables already set** by a parent shell, direnv or CI are honoured.
3. **No Quickthorn installed:** write `.quickthorn-lease.json` directly; Quickthorn picks it up later.

Docs ship shell helpers, a direnv snippet, example hooks for Claude Code, Codex and
Cursor (documentation only), and an `AGENTS.md` block: no folders at filesystem roots,
use `managed new`, one agent per worktree, tests use the session temp folder.

## Delivery order

| # | Increment | Size | Change |
| - | --------- | ---- | ------ |
| 1 | Config loaders, lease schema, `report`, `new`, `pin`, `adopt`. Read-only otherwise | M | Shipped 2026-12-03 ([archive](../openspec/changes/archive/2026-12-03-managed-folders-report/proposal.md), ADR-0164) |
| 2 | Profiles, session folders, `env`, `close`. Concurrent sessions get distinct folders | M | Shipped 2026-12-03 ([archive](../openspec/changes/archive/2026-12-03-managed-folder-sessions/proposal.md), ADR-0165) |
| 3 | Safety checks and `plan`. Still changes nothing | M | Shipped 2026-12-04 ([archive](../openspec/changes/archive/2026-12-04-managed-cleanup-plan/proposal.md), [ADR-0168](adr/0168-cleanup-plans-fail-closed-and-probe-git-as-untrusted.md)) |
| 4 | Queued `apply` and Undo, with receipt-based restore, purge, and crash recovery | L | Shipped 2026-12-04 ([archive](../openspec/changes/archive/2026-12-04-managed-folder-quarantine/proposal.md), [ADR-0170](adr/0170-move-managed-folders-through-recoverable-quarantine.md)) |
| 5 | Managed folders view in desktop and TUI | M | Archived 2026-12-05 ([archive](../openspec/changes/archive/2026-12-05-managed-folders-view/proposal.md), [ADR-0174](adr/0174-review-managed-folders-through-shared-operations.md)) |
| 6 | `schedule` and the startup report notice (automatic opt-in quarantine & purge per root/type) | S | [managed-folders-schedule](../openspec/changes/archive/2026-12-07-managed-folders-schedule/proposal.md) |
| 7 | `exec` supervised runs and project `.quickthorn/managed.toml` | M | Shipped 2026-12-07 ([archive](../openspec/changes/archive/2026-12-07-managed-exec-and-project-rules/proposal.md), [ADR-0183](adr/0183-supervise-managed-exec-and-confine-project-rules.md)) |
| 8 | Unified single-root setup, automatic tool wiring, initial scan & move/link adoption, and quick access | L | [managed-folders-unified-root](../openspec/changes/archive/2026-12-07-managed-folders-unified-root/proposal.md) |
| 9 | Agent wiring: user-environment cache variables, Claude Code and shell hooks, opt-in system temp, `managed wiring status/repair/remove`, Tool wiring card and TUI row | M | [managed-agent-wiring](../openspec/changes/archive/2026-12-09-managed-agent-wiring/proposal.md), [ADR-0185](adr/0185-wire-agents-through-the-user-environment.md). Follow-up: ship `quickthorn-cli` in the MSI |

Every increment: `FakeVfs` tests that count work, not time, and a `quickthorn-cli` product
loop.

## Settled disagreements

- **Lower scopes only add protection** (Astra), not "projects may shorten retention"
  (Muse): otherwise a cloned repository could speed up deletion.
- **No automatic backfill** of old folders (Astra): `adopt` is explicit.
- **Profiles run no programs** (Astra, Muse) instead of an opt-in pruner in profiles
  (Gemini): cache pruning goes through user commands.
- **Quickthorn does not remove Git worktrees** (Muse, Astra) in this plan (Gemini proposed
  `git worktree remove`). Revisit after `git-stage-and-worktrees`.
- **Open files on Linux and macOS** (Gemini): a rename does not prove a folder is idle,
  so the check is reported as `best_effort` there.
- **Scheduled purge** is allowed but opt-in per root (Gemini), not forbidden (Muse).

## Not in this plan

- Cleaning anything outside a configured root; a general "clean my disk".
- A daemon, killing other processes, changing antivirus, compression or tool configs
  (`doctor` may advise only).
- Moving tool-managed worktrees (T3, Claude Code, Orca): they are inventoried in place.
- Code plugins, scripting, signatures on leases, syncing leases or pins.

## Related changes

- `project-places`: confinement rules reused for `.quickthorn/managed.toml`.
- `space-usage`, `operation-engine`, `operation-undo`, `os-trash`: sizing, queue,
  undo and trash.
- `user-commands-and-command-bar` (proposed): where cache pruning commands live.
- `git-stage-and-worktrees` (proposed): worktree listing shared with the worktree report.
