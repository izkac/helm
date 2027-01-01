# 0227. Core resolves accent colors, and Soft is a second axis of every theme

- **Status**: Accepted. [ADR-0229](0229-style-selects-a-workspace-family.md) replaces Soft with Modern.
- **Date**: 2026-12-31
- **Area**: core settings, desktop, terminal, CLI
- **Related**: amends ADR-0049; ADR-0072; ADR-0099; `openspec/changes/archive/2026-12-31-appearance-customization/`

## Context

A test user found Daylight too bright and the dark themes too dark, and nobody
could choose an accent color. A free color choice can make the current row
invisible, and three frontends must agree on what a choice looks like.

## Decision

- **Background is an axis, not a theme.** `ui.background = "soft"` selects a
  hand-made palette for the current theme (`data-background="soft"` next to
  `data-theme`). Each Soft palette has its own character and declares every
  color role its theme defines. The contrast gate checks all six palettes.
- **Core turns an accent into colors.** It keeps the hue and moves lightness
  only until text roles reach 4.5:1 and edges 3:1. Desktop, terminal and CLI use
  that answer and compute nothing themselves. Brass is not computed: it keeps the
  approved `tokens.css` values.
- **The accent means "where the keyboard is", and search matches.** Pressed
  controls use `--action-fill`, which follows `--action` in Standard. Soft can
  use a stronger fill while keeping links and progress readable with `--action`.
  Notices use `--notice`. Selection, warnings and failures never follow the
  accent. In the terminal, running or finished states do not follow it either.
- **System resolves to an explicit theme** (amends ADR-0049). The desktop reads
  the device preference, sets `data-theme` to the result and listens for
  changes. `ui.system_dark_theme` picks the dark side. The CSS media block only
  covers the moment before settings load, and settings that cannot be read.

## Alternatives considered

- **A brightness slider**: in-between states look muddy and cannot all be
  checked; rejected.
- **Separate soft themes**: more tiles, and each theme needs a twin; rejected.
- **Standard with only its brightness changed**: reads like a dimmer, not a
  choice; tried and rejected by the user.
- **Resolving accents in the desktop frontend**: terminal and CLI would disagree
  or need a copy; rejected.
- **System by CSS alone (ADR-0049)**: every Soft palette and the dark-side choice
  would be declared twice; rejected.

## Consequences

- A new color role must be declared in every palette, Soft included. The gate
  fails otherwise.
- A new use of `--accent*` must be added to the list in `accentRoles.test.ts`, so
  it is a deliberate decision.
- Core holds a copy of the surface colors it needs. A test compares it with
  `tokens.css`.
- Without 24-bit color, the terminal shows a named accent as the nearest basic
  color and ignores Soft and custom colors.
