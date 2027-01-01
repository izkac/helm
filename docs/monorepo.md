# Quickthorn repository layout

> Where code lives, how the Cargo workspace relates, and day-to-day commands. Companion
> to [architecture-map.md](architecture-map.md) (conceptual architecture) and
> [ARCHITECTURE.md](ARCHITECTURE.md) (founding principles).
>
> Unlike some multi-package Node trees, **Quickthorn is a real monorepo**: one git repo, one
> Cargo workspace, atomic API evolution across core and frontends.

---

## 1. Workspace monorepo

```
quickthorn/
├── docs/                      ← architecture, guides, ADRs, agent index
│   └── adr/
├── crates/
│   ├── quickthorn-api               ← frontend API types (commands, queries, events)
│   ├── quickthorn-core              ← session, commands, listing, keymaps, config
│   ├── quickthorn-vfs               ← VfsProvider + providers
│   ├── quickthorn-ops               ← operation engine
│   ├── quickthorn-platform          ← OS-specific integration
│   ├── quickthorn-vcs               ← Git and SVN through the installed clients
│   └── quickthorn-testkit           ← FakeVfs, fault injection, fixtures
├── apps/
│   ├── quickthorn-cli               ← headless client (tests, benches, scripting)
│   ├── quickthorn-desktop           ← Tauri + SolidJS desktop app
│   ├── quickthorn-elevate           ← one-shot helper for administrator retry
│   └── quickthorn-tui               ← ratatui terminal app
├── fixtures/                  ← shared fixture data (e.g. phase0 samples)
├── openspec/                  ← specs/ + changes/ (+ archive/)
├── AGENTS.md                  ← canonical agent instructions
├── Cargo.toml                 ← workspace root
├── rust-toolchain.toml
└── .github/workflows/         ← ci.yml, deep-checks.yml, soak.yml, release.yml
```

**Why one workspace:** the frontend API evolves atomically — a core change and every
consumer adaptation land in one reviewable change; one CI pipeline enforces budgets and
coverage; `quickthorn-testkit` and fixtures are shared without publishing ceremony. The
versioned API preserves the *option* to split a frontend later (ARCHITECTURE decision 10).

### When we'd revisit

Split a frontend into its own repo only for a concrete need (e.g. community frontend with
its own release cadence). That would be an ADR.

---

## 2. Installing and running

Requires a stable Rust toolchain (`rust-toolchain.toml`). From the **repo root**:

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt
```

### Narrow / everyday commands

```bash
# Package-scoped tests (prefer while iterating)
cargo test -p quickthorn-core
cargo test -p quickthorn-vfs
cargo test -p quickthorn-cli

# Run the headless CLI
cargo run -p quickthorn-cli -- --help
cargo run -p quickthorn-cli -- ls <path-or-fixture>   # as implemented

# Coverage (matches the nightly gates; every crate's tests count for every crate)
cargo llvm-cov --no-report --workspace --exclude quickthorn-cli
cargo llvm-cov --no-report -p quickthorn-cli --lib --bins --test integration
cargo llvm-cov report -p quickthorn-core --summary-only   # one crate at a time
```

The floors are per crate and system: `floors` in `.github/workflows/deep-checks.yml`.

Set `QUICKTHORN_REQUIRE_SVN_TESTS=1` to make the `quickthorn-cli` SVN integration test fail if `svn` or `svnadmin` is missing. Without it, the test skips when either tool is missing.

The desktop frontend has its own npm project in `apps/quickthorn-desktop/frontend`
(`npm run typecheck`, `npm test`, `npm run build`).

### CI

GitHub runs the checks in two parts, both on Linux, Windows and macOS:

| Workflow | When | What |
| -------- | ---- | ---- |
| `ci.yml` | every push to `master`, every pull request | the frontend build and its tests, `fmt --check`, clippy `-D warnings`, all Rust tests except the soak tests |
| `deep-checks.yml` | nightly, and for every `v*` tag | coverage floors, the real-disk suites by name; on Linux also benchmarks and the real app in a window |

Nobody waits for these: push to `master` and carry on. A red run is the next thing to
fix, before new work: `gh run list --branch master --limit 5` shows the latest ones.

Start either by hand under **Actions**, on any branch. Tag a release only from a commit
where both are green: start **Deep checks** by hand and wait for it first. `quickthorn-tui` has no coverage floor. Soak tests are a
separate run (`soak.yml`), started by hand only.

### Local VM safeguards

On Windows development VMs, use native Windows Cargo for routine verification.
Only run Linux verification through WSL when the user explicitly requests it.
Run Cargo commands sequentially per checkout; inspect an existing build or lock
wait before starting a retry. A yielded or timed-out tool call can leave its
process tree running. Keep local builds to two workers and tests to two threads:

```powershell
cargo test -p quickthorn-core --jobs 2 -- --test-threads=2
cargo clippy -p quickthorn-core --jobs 2 --all-targets -- -D warnings
```

For persistent machine-local defaults, merge the following into the user's
`.cargo/config.toml` on each operating system used for verification. Preserve
existing settings. Cargo flags and explicit environment variables can override
these defaults when a stress check is requested; test-runner arguments belong
after `--` and are not Clippy arguments.

```toml
[build]
jobs = 2
rustc-wrapper = "sccache" # optional; install sccache to share deps across worktrees

[env]
RUST_TEST_THREADS = "2"
SCCACHE_CACHE_SIZE = "8G"
```

When using `sccache` alongside multiple coding agents on Windows, run the `sccache`
server from a persistent user logon task (`SCCACHE_IDLE_TIMEOUT=0`,
`SCCACHE_NO_DAEMON=1`) rather than letting an agent command spawn it: agent shells wrap
each command in a Windows Job Object, so a server started by one agent is terminated when
that command finishes and will abort concurrent builds with `os error 10054`.

For the 20 GB / 12-CPU Windows VM, [wslconfig.example](wslconfig.example) limits
the shared WSL 2 VM to four CPUs, 6 GB RAM, and 1 GB swap, with gradual cache
reclamation. Merge it into `%USERPROFILE%\.wslconfig`; it affects Ubuntu and
Docker Desktop together. Other hosts should choose a budget that leaves Windows
enough capacity. These settings bound resources, not execution time or disk I/O.

The limits apply only after WSL fully stops and restarts. Before `wsl --shutdown`,
inspect `wsl --list --verbose` and active Windows `wsl.exe` command lines, obtain
approval to interrupt other tasks, and stop Docker Desktop cleanly if it is
running. After restarting Ubuntu, verify `nproc` reports `4` and `free -m` shows
approximately 6 GB RAM / 1 GB swap. Do not claim the limits are active merely
because the file exists. See Microsoft's [WSL configuration reference](https://learn.microsoft.com/en-us/windows/wsl/wsl-config).

When Linux verification was requested and the limits are active, run it from Git
Bash on the current working tree, uncommitted changes included:

```bash
scripts/check-linux.sh                    # quickthorn-platform, quickthorn-vfs, quickthorn-ops tests, then Clippy
scripts/check-linux.sh quickthorn-ops folders_  # only matching tests of one crate, no Clippy
```

It refuses to start while WSL sees every processor, builds with two workers and
stops a hung run after 45 minutes. Its copy and build output stay in
`~/.cache/quickthorn-linux-check` inside WSL, so only the first run compiles
everything; delete that folder to get the space back. Do not compile on Windows
at the same time.

These safeguards follow the 2026-11-05 host investigation: overlapping Quickthorn test
and Clippy commands in WSL traced to the Codex app server inside T3 Code, working
on `favorite-dynamic-targets`. WSL exposed all twelve CPUs, while Windows CPU
samples reached 88–98%; there was no observed Linux swap use or OOM event. Cargo
logs showed build-lock waits lasting tens of minutes. This identified unsafe
verification concurrency, but did not establish the cause of the earlier freeze.

---

## 3. Environment and secrets

- Prefer **structured config** (TOML/JSON) for keymaps, themes, defaults — see
  [../AGENTS.md](../AGENTS.md) § Configuration.
- Use **env vars** for secrets and machine-local paths when introduced; ship
  `.env.example` (or equivalent); never commit real secrets.
- **Never commit** `target/`, local credential stores, or private keys.

---

## 4. Working in this repo

- **One change = one coherent outcome.** Don’t mix unrelated crate refactors with an
  unrelated CLI feature in one commit just because they happened together.
- **Cross-cutting changes are one change.** When `quickthorn-api` or VFS/listing semantics
  change, update core, CLI, desktop, TUI, tests, and snapshots together — see
  [../AGENTS.md](../AGENTS.md) § Ecosystem impact.
- **Agents commit their work; they do not push** unless the user explicitly asks, or a
  Forge task has finished (then they merge into master, push and clean up). See
  [../AGENTS.md](../AGENTS.md) § Git commits and pull requests.
- **Substantial work goes through OpenSpec** before implementation — see AGENTS.md §
  OpenSpec / Forge.

---

## 5. Things to NOT do

- ✗ **Don’t add a second package manager workspace** (npm/pnpm) at the repo root without
  an ADR — the SolidJS app keeps its own under `apps/quickthorn-desktop/frontend`.
- ✗ **Don’t let frontends depend on `quickthorn-core` internals** — speak `quickthorn-api` only.
- ✗ **Don’t put `#[cfg(target_os)]` outside `quickthorn-platform`.**
- ✗ **Don’t serialize unbounded listings** over the desktop IPC bridge.
- ✗ **Don’t commit secrets** or local env overlays.
- ✗ **Don’t lower coverage gates** to greenwash empty crates; exemptions are temporary
  and documented in CI.

---

## 6. TL;DR

- **One Cargo workspace monorepo:** crates under `crates/`, apps under `apps/`.
- Build/test/lint from the **root** with `cargo … --workspace` or `-p <name>`.
- **`quickthorn-cli` is the product loop**: a feature it cannot drive is not finished.
- Cross-cutting API/VFS changes update every consumer in one go.
- Substantial work flows through **OpenSpec**; decisions per [decisions.md](decisions.md).
