# R9 — can WebKitGTK scroll a virtualized 100k-row list at 60 fps?

Throwaway spike for risk **R9** in [`docs/MVP-PLAN.md`](../../docs/MVP-PLAN.md), which gates
Phase 2B. Tauri's Linux webview is WebKitGTK — the weakest of the three platform webviews — and
the desktop shell's viability rests on it holding 60 fps while scrolling Quickthorn's file panel.

It also measures **R2** (Tauri IPC on the hot path, budget < 5 ms per windowed query) for free,
since a virtualized list has to fetch windows while it scrolls.

## Run it

```bash
./run.sh --auto            # unattended: prints R9_RESULT JSON and exits
./run.sh                   # interactive: opens a window, press Run
./run.sh --auto wayland    # force the Wayland backend
./run.sh --auto x11        # force X11
```

**Run it on bare metal, on both display servers, and ideally on Intel, AMD and NVIDIA.** That
spread *is* the question. The runner prints `systemd-detect-virt` and the GPU up front and warns
loudly in a VM.

## What it does

- 100,000 synthetic rows, shaped exactly like `quickthorn_api::Row`, served from Rust over the real
  Tauri IPC bridge in bounded windows — the same shape Quickthorn ships, so payload cost is
  representative.
- A SolidJS virtualized list: only the visible rows plus overscan exist in the DOM, positioned
  with `transform`.
- A **scripted** scroll of 600 frames at ~3.5 screens/second. Scripted, never manual: a human
  dragging a scrollbar produces a different velocity every run, and comparing across machines is
  the whole point.
- Reports frame-time p50/p95/p99/max, dropped frames against the 16.67 ms budget, and IPC
  roundtrip percentiles.

The gate is **p95**, not p50. A p50 pass with a bad tail still stutters visibly, and stutter is
what a user notices.

## Results so far

| Host | Display | GPU | Verdict |
| ---- | ------- | --- | ------- |
| VMware guest (i7-1165G7) | X11 | VMware SVGA II (no accel) | **Inconclusive — see below** |

Bare metal: **not yet run.** That run is what closes R9.

### The one finding that does transfer

**WebKitGTK rendered nothing at all until `WEBKIT_DISABLE_DMABUF_RENDERER=1` was set.** With no
environment variables, the process starts, stays alive, and never maps a window — no error, no
diagnostic, `wmctrl -l` simply does not list it. That is not a performance result; it is a
fragility result, and it transfers regardless of the VM caveat: a toolkit that silently renders
nothing on an unsupported graphics stack will do the same to some fraction of real users, and
they will report it as "Quickthorn doesn't start."

Worth checking on real hardware whether the same workaround is needed on any driver — especially
NVIDIA, where this class of WebKitGTK problem is most often reported.

### The numbers, and why they do not answer R9

With `WEBKIT_DISABLE_DMABUF_RENDERER=1` on the VM: 43.9 fps mean, frame p95 32 ms, 96.8 % of
frames over budget, IPC p50 8 ms / p95 11 ms. Both verdicts FAIL.

**Do not cite these as evidence against Tauri.** A VMware SVGA adapter has no acceleration, so a
slow result implicates the virtualized graphics stack, not the webview — exactly the "slow tells
you nothing" case the runner warns about. They are recorded only to show the harness produces
well-formed output end to end.

## Reading a result

```json
{
  "fps_mean": 43.9,
  "frame_ms": { "p50": 22, "p95": 32, "p99": 41, "max": 44 },
  "dropped_frames": 576, "dropped_pct": 96.8,
  "ipc_ms": { "p50": 8, "p95": 11, "max": 13 },
  "verdict": { "r9_scroll_60fps": "FAIL", "r2_ipc_under_5ms": "FAIL" }
}
```

- `r9_scroll_60fps` PASS requires frame p95 ≤ 16.67 ms.
- `r2_ipc_under_5ms` PASS requires IPC p95 ≤ 5 ms (`ARCHITECTURE.md` §3).

## What each outcome means for Phase 2B

- **PASS on real hardware, both display servers** → R9 closes, 2B proceeds on Tauri as planned.
- **FAIL** → this is a `docs/tech-stack.md` §4 decision needing an ADR. The escape hatch is cheap
  precisely because of P2: the identical SolidJS app can ship in a different shell **on Linux
  only** (Tauri's webview layer is pluggable; a Linux-only Electron build changes zero lines of
  core or app code). Distasteful, but bounded — that optionality is what P2 has been buying.
- **PASS only with an env workaround** → usable, but the workaround has to ship in the launcher
  and be documented, and that is worth knowing before the panel is written rather than after.

## When this is done

Record the answer — an ADR if it changes the shell decision, otherwise a line closing R9 in
`docs/MVP-PLAN.md` — then delete this directory. It is not workspace code (`exclude = ["spikes"]`
in the root `Cargo.toml`) and nothing depends on it.
