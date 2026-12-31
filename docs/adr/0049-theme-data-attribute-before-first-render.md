# 0049. Theme is a `data-theme` attribute applied before first render

- **Status**: Accepted; how System follows the device amended by [ADR-0227](0227-core-resolves-accent-colors-and-soft-is-a-second-axis.md)
- **Date**: 2026-08-02
- **Area**: helm-desktop frontend
- **Related**: openspec/changes/archive/2026-08-02-phase-7-ux-polish/, ADR-0047

## Context

The shell ships three themes plus a `system` mode. `tokens.css` already had a
`:root` dark block and a `prefers-color-scheme: light` block, so an explicit
user choice has to beat the media query without either duplicating every role
or fighting the cascade.

## Decision

- The frontend selects its theme from `data-theme` on the root element:
  absent or `"system"` follows `prefers-color-scheme`; `dark`, `light` and
  `night-helm` force that theme.
- The media-query block is **narrowed** to
  `:root:not([data-theme]), :root[data-theme="system"]` rather than adding a
  competing explicit-dark block. An explicit attribute of any value therefore
  cannot match it, and the outcome does not depend on source order.
- `system` mode sets **no attribute**, so OS preference changes re-evaluate
  natively in CSS — no `matchMedia` listener exists or is needed.
- `main.tsx` queries settings and sets the attribute **before** `render()`.
- A theme is a re-picking of the existing role tokens. Never new
  per-component colours; `base.css` holds no colour literals, and
  `scripts/check-contrast.mjs` parses the real stylesheet to enforce the
  contrast floors in every theme.

## Alternatives considered

- **Add `:root[data-theme="dark"]` alongside the media query** — rejected:
  duplicates the base palette and makes correctness depend on source order.
- **Mount, then apply the attribute** — rejected: paints one frame in the
  wrong theme.
- **A `matchMedia` subscription for system mode** — rejected as dead code; CSS
  already does it.

## Consequences

### Positive
- Adding a theme is one `[data-theme="…"]` block of role values.
- The acceptance run reports the resolved attribute, so the persisted theme
  reaching the DOM is machine-checkable.

### Negative
- Startup costs one local IPC query before first paint.
- The `<body>` background still resolves from the linked stylesheet before
  that query returns, so a wrong-coloured background can appear pre-mount.
  Truly zero flash would need the attribute inlined into `index.html`.
- The light palette is declared twice (explicit block and media query); a
  parity check in the contrast script keeps the two from drifting.

## References

- Archive: `openspec/changes/archive/2026-08-02-phase-7-ux-polish/`
- Spec: `openspec/specs/desktop-theming/spec.md`
