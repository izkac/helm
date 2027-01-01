# Quickthorn — agent instructions

This file is read by Claude Code, Cursor, Codex CLI, and other coding agents when
working in the Quickthorn repository. It is the **canonical, agent-agnostic** instruction
set.

Running the product: [`docs/running-quickthorn.md`](docs/running-quickthorn.md) — build and drive
Quickthorn (desktop, `quickthorn-tui`, headless `quickthorn-cli`).
Repo layout: [`docs/monorepo.md`](docs/monorepo.md).
Conceptual architecture: [`docs/architecture-map.md`](docs/architecture-map.md).
Founding document (principles, budgets, keymap, reliability): [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## What Quickthorn is

Quickthorn is a modern, cross-platform, dual-pane file manager in the spirit of Total
Commander — keyboard-first, focused, and fast. It is **not** a feature-parity clone.

It ships as a **Cargo workspace monorepo** with a headless Rust core and swappable
frontends:

| Piece | Role |
| ----- | ---- |
| `crates/quickthorn-core` (+ `quickthorn-vfs`, `quickthorn-ops`, `quickthorn-platform`, `quickthorn-api`) | Product logic: VFS, listing, operations, commands, keymaps |
| `apps/quickthorn-cli` | Headless client — integration tests, benches, scripting (P2 proof) |
| `apps/quickthorn-desktop` | Tauri 2 + SolidJS desktop UI (first shipping frontend) |
| `apps/quickthorn-tui` | ratatui terminal UI (second frontend; core in-process) |
| `crates/quickthorn-testkit` | Fake VFS, fault injection, fixtures |

**Rules of the product** (full detail in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)):

- **P1** — Performance budgets are enforced; data-heavy paths stay in Rust; frontends hold windows, not full listings.
- **P2** — Headless backend, swappable frontend. If it can’t be driven via `quickthorn-cli`, it isn’t finished.
- **P3** — Total Commander keybindings by default (documented deviations only).
- **P4** — Regression contract + `quickthorn-testkit`; no panics in core crates.

## Documentation contract

Written decisions and references live under [`docs/`](docs/). **Do not bulk-read all
of `docs/`.** Use the map and pull only what the task needs:

1. **Map** — [`docs/AGENT-INDEX.md`](docs/AGENT-INDEX.md) (topic → path → when to read).
2. **Architecture** — [`docs/architecture-map.md`](docs/architecture-map.md) for structure;
   [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for founding principles, budgets,
   keymap, and reliability policy; [`docs/monorepo.md`](docs/monorepo.md) for layout
   and day-to-day commands.
3. **Tech stack** — [`docs/tech-stack.md`](docs/tech-stack.md) before adding a dependency.
4. **Decisions** — skim [`docs/decisions.md`](docs/decisions.md) before contradicting a
   recorded decision, or when creating/superseding an ADR.
5. **MVP plan** — [`docs/MVP-PLAN.md`](docs/MVP-PLAN.md) when scoping phase work.

Combine **one or two scoped docs** with the relevant rows from the index — not the
entire tree.

## Configuration: ENV vs structured config

Quickthorn settings should stay reviewable and typed. Prefer:

1. **Structured settings in committed or example data files** (TOML/JSON) owned by
   core — keymaps, themes, defaults. Schema lives next to the loader; fail fast on
   malformed input.
2. **Environment variables for secrets, machine-local paths, and feature toggles**
   that rotate independently of code. Document every one in a checked-in
   `.env.example` (or equivalent) when introduced.
3. **Always ship an `.example` for both.** Real secrets and local overlays are
   gitignored.
4. **Loader contract.** Resolve paths relative to a documented root; clear errors if
   a path is set but missing/malformed; document the schema next to the loader.

When in doubt: if you’d want to diff, code-review, or hand-edit the value, it’s
structured — keep it out of a single opaque env var.

## Coding guidelines (behavioral)

Behavioral guidelines to reduce common LLM coding mistakes. Merge with task-specific
instructions as needed.

**Tradeoff:** These guidelines bias toward caution over speed. For trivial tasks, use
judgment.

### 1. Think before coding

**Don't assume. Don't hide confusion. Surface tradeoffs.**

Before implementing:

- State your assumptions explicitly. If uncertain, ask.
- If multiple interpretations exist, present them — don't pick silently.
- If a simpler approach exists, say so. Push back when warranted.
- If something is unclear, stop. Name what's confusing. Ask.

### 2. Simplicity first

**Minimum code that solves the problem. Nothing speculative.**

- No features beyond what was asked.
- No abstractions for single-use code.
- No "flexibility" or "configurability" that wasn't requested.
- No error handling for impossible scenarios.
- If you write 200 lines and it could be 50, rewrite it.

Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.

### 3. Surgical changes

**Touch only what you must. Clean up only your own mess.**

When editing existing code:

- Don't "improve" adjacent code, comments, or formatting.
- Don't refactor things that aren't broken.
- Match existing style, even if you'd do it differently.
- If you notice unrelated dead code, mention it — don't delete it.

When your changes create orphans:

- Remove imports/items that **your** changes made unused.
- Don't remove pre-existing dead code unless asked.

The test: every changed line should trace directly to the user's request.

### 4. Goal-driven execution

**Define success criteria. Loop until verified.**

Transform tasks into verifiable goals:

- "Add validation" → write tests for invalid inputs, then make them pass
- "Fix the bug" → write a test that reproduces it, then make it pass
- "Refactor X" → ensure tests pass before and after

For multi-step tasks, state a brief plan:

```
1. [Step] → verify: [check]
2. [Step] → verify: [check]
3. [Step] → verify: [check]
```

Strong success criteria let you loop independently. Weak criteria ("make it work")
require constant clarification.

**These guidelines are working if:** fewer unnecessary changes in diffs, fewer rewrites
due to overcomplication, and clarifying questions come before implementation rather than
after mistakes.

## Technical decisions

When choosing between approaches — architecture, crates, APIs, refactors — **do not
optimize for short-term development cost**. Time-to-ship and "quick hack" convenience
are weak tie-breakers.

**Prefer instead:** quality, simplicity, robustness, scalability, and long-term
maintainability — aligned with founding principles P1–P4. Pick the design that stays
correct and easy to evolve; invest the extra implementation effort when it buys lasting
clarity or reliability.

Honor [`docs/tech-stack.md`](docs/tech-stack.md) and existing ADRs. Direction changes
(new major dependency, swap a layer) get an ADR.

## Tests

### Keep the development host responsive

On Windows, run builds, tests, and lint natively. Do not switch to WSL to bypass a
slow, blocked, or failing native command. Use WSL only when the user explicitly
requests Linux verification; report missing Linux evidence otherwise.

- Run one Cargo build/test/lint command at a time per checkout, including across
  agents. A build-directory lock wait is a reason to inspect the existing command,
  not to start another retry or create another target directory.
- Builds carry no debug symbols and use Rust's bundled LLVM linker (`rust-lld`) on
  Windows, for every agent and terminal alike: the repo sets
  `[profile.dev] debug = false` in `Cargo.toml` and, on Windows, `linker = "rust-lld"`
  with `-C linker-flavor=lld-link` and `/DEBUG:NONE` in `.cargo/config.toml` (the MSVC
  linker writes a PDB otherwise and links much more slowly). Nothing to set per tool. Do
  not override them with `RUSTFLAGS`, `CARGO_PROFILE_*` or a different `debug` level
  unless the user asks for a debugging session: any change rebuilds everything and
  multiplies disk use.
- When the system drive is short of space, prefer the approved developer
  folder for builds. Preview with `quickthorn-cli managed protect run --volume <home>
  --growth <estimate> --tool cargo --repo <worktree> --dry-run`. Replace
  `--dry-run` with `-- cargo <args>` for an approved launch. If unavailable,
  use an agreed task-specific build folder on a drive with sufficient space.
  Never change global temp or tool settings for a build.
- On a shared development VM, use at most two Cargo build workers (`--jobs 2`) and
  two test threads (`-- --test-threads=2`, for test binaries). Explicitly requested
  stress/parallelism checks may override these limits.
- Track each command until it exits. A tool timeout or yielded session does not
  mean its child processes stopped. Inspect and resolve the old process tree
  before retrying; stop only work owned by the current task.
- WSL verification requires active CPU/RAM/swap limits first. See
  [local VM safeguards](docs/monorepo.md#local-vm-safeguards) for the shared WSL
  budget and activation checks. Do not shut down other tasks' WSL/Docker workloads
  without user approval.

### One integration-test binary per crate

Every `.rs` file directly in a crate's `tests/` folder is a **module of one test
binary**, `tests/integration.rs` (`autotests = false` in the crate's `Cargo.toml`).
Cargo would otherwise link each file into its own ~25 MB executable; with ~490 test
files that filled the disk and spent most build time linking.

- **Add a test file:** create `tests/<name>.rs` and add `mod <name>;` to
  `tests/integration.rs` (keep the list sorted). An unregistered file is not compiled;
  the `every_test_file_is_registered` test fails until you add it. Do not add
  `[[test]]` entries for ordinary tests.
- **Run tests:** one file — `cargo test -p <crate> --test integration <name>::`; all of
  a crate's integration tests — `cargo test -p <crate> --test integration`; one test —
  `cargo test -p <crate> --test integration <name>::<test_fn>`. Add the usual
  `--jobs 2` and `-- --test-threads=2`.
- **Shared helpers** are declared once in `tests/integration.rs` (`mod support;` or
  `#[path = "support/x.rs"] mod x;`) and used from test files with `use crate::support;`.
  Never write `mod support;` inside a test file: it would look for
  `tests/<file>/support.rs`.
- **All of a crate's integration tests share one process** and run on parallel threads.
  Do not change process-wide state (environment variables, current directory, global
  hooks) from a test. If a test truly must, give that file its own `[[test]]` target
  with a comment saying why, like `quickthorn-desktop`'s `queue_dir`.
- **Re-running the test binary as a child process** (`current_exe()` with `--exact`):
  the test name includes the module path, e.g. `--exact crash::crash_child`.
- **quickthorn-cli soak tests** (`tests/soak_*.rs`) are a separate `soak` binary, registered in
  `tests/soak.rs`: `cargo test -p quickthorn-cli --test soak`. They are not part of
  `--test integration`.
- **insta snapshots** are named after the module path:
  `tests/snapshots/integration__<file>__<snapshot>.snap`.
- **CI steps that run one suite** use `scripts/ci/test-module.sh <crate> <module>`,
  which fails when the filter matched no test (`cargo test <filter>` alone exits 0).

When you **add** behavior or **materially change** existing logic (not typo-only,
comment-only, or purely cosmetic edits), **add or update tests** in the same change.
Refactors should keep tests green; update tests when behavior or contracts change.

**Bug fixes:** every fix ships with a regression test that failed first (P4). Name or
reference the issue in the test.

**Definition of done = the tests you added/updated pass for the code you changed.** Run
the **narrowest** command for the affected surface — you do not need the full workspace
suite after every edit.

| Surface | Runner | Narrow command (repo root) |
| ------- | ------ | -------------------------- |
| Library crate | `cargo test` | `cargo test -p quickthorn-core` (or `quickthorn-vfs`, `quickthorn-ops`, …) |
| CLI | `cargo test` + manual | `cargo test -p quickthorn-cli`; exercise via `cargo run -p quickthorn-cli -- …` |
| Property tests | `proptest` (dev-dep where present) | included in `cargo test -p <crate>` |
| API snapshots | `insta` | `cargo test -p quickthorn-api` / `quickthorn-cli`; `cargo insta review` if needed |
| Coverage gates | `cargo llvm-cov` | see `floors` in `.github/workflows/deep-checks.yml`: one per crate and system |

Prefer **`quickthorn-testkit` / `FakeVfs`** for core logic. Real-disk tests validate providers,
not the logic above them. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) §8 for the
philosophy, and [`docs/core-guide.md`](docs/core-guide.md) for the harness in practice —
`FakeVfs` builders, scripted watch streams, the stepped test clock, fault injection, and
hostile/stress fixtures.

**Assert work, not wall-clock.** Regression guards in `cargo test` should count
algorithmic quantities (filter evaluations, landed batches, comparisons); timing
assertions flake on loaded runners, and a flaky gate gets ignored. Wall-clock belongs in
`quickthorn-cli bench --check` and [`docs/benchmarks.md`](docs/benchmarks.md).

## Product loop (headless first; UI e2e later)

Unit tests cannot see **wiring**. Features with real seams must be proven through the
**product entry point** once:

1. **Primary loop today:** drive the capability end-to-end via **`quickthorn-cli` against a
   headless core** (P2 definition of done). Assert the **domain side effect** (listing
   window, sort order, job outcome), not that a string merely printed.
2. **Desktop UI loop (when the panel exists):** Playwright against the Tauri webview —
   presentation and input forwarding only; product logic stays in core tests.
3. **Do not skip the loop because the feature is complicated.** Many seams are exactly
   when wiring breaks silently.
4. **Stop and ask the user first** when the loop needs *new infrastructure* (no harness
   yet for that surface, third-party service the harness can’t drive, setup with no API
   path). That is a project, not a test — give rough cost and let the user decide.

In an OpenSpec change, record e2e outcome explicitly (`notApplicable` with a real reason
is fine; silence is not).

**Keeping runs honest:**

- Prefer package-scoped `cargo test -p …` while iterating. For routine cross-cutting
  Forge verification, cover the workspace without the long-running CLI soak tests
  (for example, `cargo test --workspace --exclude quickthorn-cli`, then `cargo test -p
  quickthorn-cli --lib --bins --test integration`; never `--test soak`). Run soak tests
  only when the user explicitly asks for them; they are an on-demand
  reliability/performance exercise, not a per-session completion gate.
- Don’t “fix” a red product-loop assertion by relaxing it to match broken behavior.
- A flaky test is a bug in code or harness — never quarantine indefinitely (P4).

## Linting and formatting

Code must stay **clippy- and rustfmt-clean**. Treat Clippy errors like failing tests.

| Check | Narrow command |
| ----- | -------------- |
| Format | `cargo fmt` (CI: `cargo fmt --check`) |
| Lint | `cargo clippy -p <crate> --all-targets -- -D warnings` |
| Workspace lint | `cargo clippy --workspace --all-targets -- -D warnings` |

**Core policy (P4):** `quickthorn-core`, `quickthorn-vfs`, and `quickthorn-ops` deny `unwrap` / `expect` /
`panic!` via workspace Clippy lints (allowed in tests per `clippy.toml`). Prefer typed
errors (`thiserror`) with actionable context.

Don’t broaden lint policy or mass-reformat the tree as a side effect. If an error is
pre-existing and unrelated to your change, leave it and note it.

## Settings

Every new or changed user-facing setting follows [`docs/settings-ux.md`](docs/settings-ux.md)
(plain words, explanation, validation with a fix, reachable from `quickthorn-cli` with `--json`
and a dry run) and is added to [`docs/agent-settings-guide.md`](docs/agent-settings-guide.md)
in the same change.

## Ecosystem impact (update downstream consumers)

Quickthorn shares contracts across crates and frontends even when code is split. **When a
change could affect anything outside the crate or app you are editing, update every
affected part in the same change** unless the user explicitly scopes narrower.

### When this applies

Treat a change as cross-cutting when it alters any of:

- **`quickthorn-api` shapes** — commands, queries, events, schemas (snapshot-guarded).
- **VFS / listing / ops semantics** consumed by core and CLI (and later desktop/TUI).
- **Keymap / command IDs** — bindings are data; command registry is shared.
- **Performance budgets** or CI gates (§3 / §8 of the founding doc).
- **Fixtures / FakeVfs** contracts used by multiple crates.

Local-only refactors (private helper rename, comment fix, internal logic with no
contract change) do **not** trigger this rule.

### What to update

Before claiming done, trace consumers:

1. **All frontends that exist** — at minimum `quickthorn-cli`; later `quickthorn-desktop` and
   `quickthorn-tui` when they consume the surface.
2. **Tests** — crate tests **and** CLI/integration coverage for the path.
3. **Docs** — `docs/`, ADRs when architectural, `.env.example` / config examples when
   config changes.
4. **OpenSpec** — specs under `openspec/specs/` when implementing or modifying a
   capability.
5. **API snapshots** — update `insta` snapshots deliberately in the same change; a
   breaking API change needs a version bump narrative.

State briefly which downstream areas you checked. If something is intentionally out of
scope because the user said so, say that explicitly.

## Logging

Prefer structured logging when introduced (likely `tracing` in Rust crates). Do not
sprinkle ad-hoc `println!` in library crates for shipped paths. Frontends may use
devtools/`console` sparingly for UI-only diagnostics.

Until a logging ADR lands, match whatever the touched crate already does; don’t invent
a parallel system.

## Git commits and pull requests

Agents **commit their work.** When you finish a coherent unit of work, run `git commit`
with an appropriate message — don't leave your changes uncommitted for the user to clean
up. Stage the files your change touched and commit them; keep **one change = one coherent
commit** and split unrelated concerns into separate commits rather than lumping them
together.

Write an **appropriate commit message**: a concise, imperative subject line (≈50–72 chars)
saying what changed, plus a short body explaining the *why* whenever it isn't obvious from
the diff. Match the conventions already visible in `git log`.

Never commit secrets, credentials, or local env overlays.

Never commit raw test evidence: screenshots, logs, recordings or result files. Record
the outcome in words. Test on made-up folders, and keep real file names, user names,
computer names and email addresses out of code, tests, documents and commit messages.

**Pushing and opening PRs still require an explicit request,** except for the Forge
finish below. Do **not** run `git push`, `gh pr create`, or equivalent unless the user
asks in the current message (e.g. "push this", "open a PR"). Branch hygiene and the rest
of the git workflow are in [`docs/monorepo.md`](docs/monorepo.md) § Working in this repo.

### GitHub checks: fix a red master first

Work goes straight to `master`; the checks run on GitHub afterwards and nobody waits for
them. So before starting new work, look at the latest runs:
`gh run list --branch master --limit 5`. If **CI** or **Deep checks** failed, tell the
user and fix that first, also when another session caused it. A flaky test counts as a
failure: find the cause, do not just run it again. Tag a release only from a commit where
both are green. When each runs: [`docs/monorepo.md`](docs/monorepo.md) § CI.

### After a Forge task: merge, push, clean up

When a Forge session reaches `done` (final review approved, change archived and
committed), finish the delivery without waiting to be asked. This is a standing user
request and counts as the explicit push request above. Skip it only when the user said
not to merge or push this task.

1. **Merge master into the task branch, in the worktree.** `git fetch`, then merge
   `origin/master` and resolve conflicts there (index files such as
   `docs/adr/README.md`: keep both rows).
2. **Check the merged tree.** Workspace clippy, plus the tests of every crate both sides
   changed. Fix breaks on the task branch, never on master.
3. **Fast-forward master** in the main checkout with `git merge --ff-only <branch>`. If
   that checkout is not on `master`, or its uncommitted work blocks the merge, stop and
   ask. Never stash, reset or overwrite another session's work.
4. **Push** `master` to `origin`. Never force-push. If the push is rejected because
   master moved, go back to step 1.
5. **Clean up what this task created:** remove the worktree (`git worktree remove`),
   delete the task branch locally and on `origin` if it was pushed, delete its Cargo
   target directory (only a private output folder created by this task), and stop any build, test or app
   processes it started. Its Forge session folder goes with the worktree; the archived
   change, ADR and commits are the durable record. Never remove another session's
   worktree, branch, target directory or processes.

If a step fails in a way you cannot fix safely, stop and report where it stopped and
what is left.

## OpenSpec workflow

Substantial features and fixes go through **OpenSpec** (`openspec/`). Specs live under
[`openspec/specs/`](openspec/specs/) and in-flight changes under
[`openspec/changes/`](openspec/changes/); archived changes under
`openspec/changes/archive/YYYY-MM-DD-<slug>/`.

- **Capabilities are flat, domain-named** (e.g. `vfs-provider`, `listing-engine`,
  `frontend-api`, `fake-vfs-harness`, `quickthorn-cli-ls`, `ci-reliability`). Quickthorn is a
  **single product** — name a capability after the domain concern it owns.
- When working on a capability, read **only** the spec(s) that capability touches plus
  any it directly consumes.
- Archive folders follow `YYYY-MM-DD-<slug>/`.
- OpenSpec skills/commands (`openspec-*`, `opsx:*`) are vendor-managed — **do not
  hand-edit** them. Quickthorn-specific behavior lives in `AGENTS.md` and these docs.

For substantial work, the **`forge`** skill orchestrates triage → brainstorm → OpenSpec
plan → subagent-driven TDD → verify → review → finish — invoke with `/forge` (or skip
with `/forge:skip` for trivial work). See § Available skills.

Prefer **DEFERRED** notes over scope creep. Account explicitly for pre-existing issues
vs. regressions when reporting status.

**Finish a change by archiving it** when every task is done and tests pass —
`openspec archive <slug> --yes` (or equivalent `mv` into
`openspec/changes/archive/YYYY-MM-DD-<slug>/`). Then run the archive-to-adr judgment
below.

## After archiving an OpenSpec change

Whenever an `openspec archive` (or equivalent move into
`openspec/changes/archive/YYYY-MM-DD-…/`) succeeds:

1. Follow **archive-to-adr**: decide whether the change warrants an ADR per
   [`docs/decisions.md`](docs/decisions.md) § 2, then either create
   `docs/adr/NNNN-<topic>.md` (and update `docs/adr/README.md`) and add a
   `## Decision record` section to the archived `proposal.md`, **or** stamp
   `No ADR — non-architectural change` on that `proposal.md`.
2. **Commit the archive** with a clear subject line (push only if the user asked):

   ```text
   openspec: archive <change-slug>
   ```

Use the **`archive-to-adr`** skill when available; hooks may remind you, but run the
judgment yourself after archiving.

## Available skills (this repo)

Agent skills live under `.claude/skills/`, `.cursor/skills/`, and `.opencode/skill/`
(and user-level Forge / archive-to-adr installs). Reach for a skill when the task
matches:

| Skill | Use for | Trigger |
| ----- | ------- | ------- |
| **`forge`** | Disciplined workflow for substantial features/fixes | `/forge` (skip with `/forge:skip`) |
| **`archive-to-adr`** | Distill an archived OpenSpec change into an ADR (or stamp `No ADR`) | After an `openspec archive` |
| `openspec-propose` / `openspec-apply-change` / `openspec-archive-change` / `openspec-explore` (`opsx:*`) | Vendor OpenSpec workflow `forge` builds on | Planning / implementing / archiving / exploring |
| `code-review`, `security-review` (Cursor) | Review passes | Quick or thorough review requests |

Do not invent skills that aren’t present; check the directories above and user skill
installs. Forge workflow skills are orchestrated by Forge — don’t edit vendor planning
engine copies.
