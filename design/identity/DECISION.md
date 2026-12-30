# V2-d identity decision

## App icon — 2026-12-29

With the new product name the user chose the **Stem**: two blue panes, and between
them a white stem with one thorn to each side, because files go both ways.
[`app-icon.svg`](app-icon.svg) and its heavier small-size drawing
[`app-icon-small.svg`](app-icon-small.svg) are the sources of every shipped icon.
It keeps the blues of the Split H mark of 2026-09-08, which stood for the old name.
A dark green Thorn Q was tried first and dropped the same day, before any release:
it looked dull, and its dark tile looked small on a dark taskbar. Colour therefore
runs to the very edge. Workspace colours and Phosphor action icons do not change.

Refined 2026-12-30, same design: the thorns now flow into the stem without a corner,
their tips sit further apart, the tile corners are slightly rounder, and both panes are
lit from the top left. The stem is tinted at both ends, because its white ends vanished
on a light background and the icon looked cut in two.

The V2-d decision below remains the historical record of the earlier selection.

> **Superseded in part — 2026-09-06.** The palette, row-icon-colour and
> density-grid clauses below are superseded by
> [ADR-0099](../../docs/adr/0099-workspace-refresh-amends-the-identity-palette-and-icon-rules.md)
> and [`design/workspace-refresh/`](../workspace-refresh/), which measure
> Daylight and Night Quickthorn from the user-approved workspace images and move to
> a compact 27 / default 33 / comfortable 39px row grid with native themed
> row-icon colour. The icon-set choice (Phosphor), motion language and R9
> plan below are unaffected and remain in force. The text below is kept as
> the historical record of the original decision.

**Date:** 2026-08-13 · **Decided by:** user pick from `index.html`
(no revision round used — first viewing was accepted).
This record is the input contract for the `v2-d-implement-identity` change.

## Winning identity: A — Night Quickthorn Mk II

Night Quickthorn wins its second contest, this time as a full identity against two
built-to-win challengers (Signal Mk II, Ember):

- **Palette:** the shipped navy + brass signature (`candidates.mjs`,
  `night-quickthorn-mk2`), now with a first-class light variant ("day watch":
  navy-tinted paper, deepened brass accent at hue 85). All 36 contrast checks
  pass the shipped gate's thresholds, including the inactive cursor outline
  at ≥3:1 which dark/light currently exempt.
- **Density:** three modes — compact 18 px / default 22 px / comfortable
  26 px rows with 12 / 14 / 16 px icons. Implementation must first resolve
  the `--row-height` token ↔ `ROW_HEIGHT` JS-constant duplication
  (`FilePanel.tsx`) so the virtualizer follows the token.
- **Motion: "Steady Quickthorn"** — ease `cubic-bezier(0.16, 1, 0.3, 1)` (the
  shipped `--ease-out`), 4 px entrance rises, hover at `--motion-fast`,
  overlays at `--motion-med`, entrances at `--motion-slow`. No new budget:
  the existing 80/160/200 ms tokens, chrome only, rows never animated.

## Icon set: Phosphor (regular weight)

Full adoption across all glyph roles — entries, providers, and UI glyphs;
the hand-drawn set retires at implementation (it remains in
`design/signature-theme/` and git history).

- Filled shapes stay legible at the real 14 px row size where 2 px-stroke
  outline sets (Lucide, Tabler) go muddy — the deciding factor on
  `icons.html`.
- 9000+ glyphs across 6 weights: room for density modes to re-weight
  (e.g. thin/light at comfortable sizes) without changing sets, and for the
  TUI/desktop pairing to stay coherent as surfaces grow.
- License: MIT (`@phosphor-icons/core`); vendor the SVGs (or package) with
  license text preserved.

## R9 real-GPU verification plan (release-blocking, V2-PLAN §5)

- **Acquire one reference mini-PC** (used ThinkCentre Tiny / NUC class,
  Intel iGPU, ~€150–250) running bare-metal Linux; verify the frame budget
  under both X11 and Wayland on it. **Purchase trigger: V2-c completion**
  (hardware arrives before V2-d implementation needs it).
- **AMD + NVIDIA coverage via a beta-tester hardware matrix** during the
  V2-d soak: at least one bare-metal report per vendor, X11 or Wayland each,
  using the existing `QUICKTHORN_UI_AUTORUN=1` instrument with
  `QUICKTHORN_UI_TRUST_TIMING=1` so the absolute 60 fps gate is actually enforced.
- The VM-relative perf baseline (`perf-baseline.json`) stays the CI gate
  throughout; R9 closes on the real-hardware reports, not on CI.

## What `v2-d-implement-identity` must deliver (scope contract)

1. Night Quickthorn Mk II tokens land in `tokens.css` (the light variant becomes
   the shipped light theme for `data-theme="night-quickthorn"`-adjacent modes as
   designed there) and in the TUI theme layer — one definition source,
   role-named, per proposal D3/thread-3 (extend, don't fork).
2. Phosphor icons replace the hand-drawn set on both frontends' equivalents
   (desktop SVG; TUI keeps its text glyphs — terminal constraints allow no
   more).
3. Density modes wired through settings + virtualizer; motion pass and
   empty-state/first-run-intro restyle per the V2-d slice; soak + R9 per the
   plan above.
