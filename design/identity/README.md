# V2-d identity exploration

Three full-identity candidates for the V2-d visual-identity pass
(`openspec/changes/v2-d-identity-exploration/`), rendered on a replica of the
current V2-b desktop shell. Successor to `design/signature-theme/` (frozen as
the historical record of the Night Quickthorn pick).

## Use

```bash
node design/identity/build.mjs          # regenerate all pages (contrast-gated)
node design/identity/check-candidates.mjs   # print every contrast ratio
```

Open `index.html` in a browser (via any static server or `file://`). Each
candidate links a **Shell** page (dark/light and icon-set switchers), a
**Density** triptych (18 / 22 / 26 px row grids), and a **Motion** demo.
`icons.html` is the icon-set comparison — one global decision, viewable in
every candidate palette at the real sizes (14 px rows, 16 px chrome).

## Files

- `candidates.mjs` — the three candidates: every colour role `tokens.css`
  names, re-picked per dark/light variant, plus each candidate's motion
  language. Data only.
- `build.mjs` — renders the pages from `candidates.mjs`; refuses to build a
  candidate that fails contrast.
- `check-candidates.mjs` — same OKLCH → WCAG math, thresholds, and role pairs
  as the shipped CI gate (`apps/quickthorn-desktop/frontend/scripts/check-contrast.mjs`),
  with `--cursor-outline-inactive` gated for every candidate (new identities
  inherit no legacy exemption).
- `DECISION.md` — written at pick time: winning identity, icon-set decision,
  rationale, R9 hardware plan. The input contract for `v2-d-implement-identity`.
- `app-icon.svg` — the Thorn Q app icon: a ring with a short thorn for the tail
  of the Q, on dark green. `app-icon-small.svg` is its heavier drawing for 32 px
  and less. The shipped icons in `apps/quickthorn-desktop/icons/` are
  rendered from them. See [packaging instructions](../../docs/packaging.md#app-icon)
  for regeneration, including the frontend favicon.
- `icons/` — comparison assets, mockup-use only (never imported by the app):

| Set | Source | License |
|---|---|---|
| `icons/hand-drawn/` | the shipped Quickthorn glyphs (`FilePanel.tsx`, `paneLocations.ts`, `main.tsx`) | project-owned |
| `icons/lucide/` | `lucide-static@0.542.0` via unpkg | ISC |
| `icons/phosphor/` | `@phosphor-icons/core@2.1.1` (regular weight) via unpkg | MIT |
| `icons/tabler/` | `@tabler/icons@3.34.0` (outline) via unpkg | MIT |

All three open sets permit bundling with attribution preserved; adopting one
in the product would vendor its SVGs (or package) under its license text.

## Rules the mockups honor

- Motion only on chrome, never on `.row`; durations only via the shipped
  80/160/200 ms tokens; everything collapses under `prefers-reduced-motion`.
- Every candidate variant passes the shipped contrast thresholds *before*
  pages are emitted — no candidate can win and then fail CI.
- Timebox (design D3/R7): exactly three candidates, at most one revision
  round after first viewing.
