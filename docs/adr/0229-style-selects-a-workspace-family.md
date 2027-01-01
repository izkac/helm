# 0229. Style selects a family of workspaces

- **Status**: Accepted
- **Date**: 2027-01-01
- **Area**: core settings, desktop, terminal, CLI
- **Related**: amends [ADR-0227](0227-core-resolves-accent-colors-and-soft-is-a-second-axis.md) · [Modern theme family](../../openspec/changes/archive/2027-01-01-modern-theme-family/proposal.md)

## Context

People who tried Soft found that the workspaces still felt like brighter or
dimmer versions of Standard. They wanted different controls, typography and
visual cues while keeping the same number of files on screen. Saved profiles
already specify a theme, an accent and a preference for dark devices.

## Decision

Style selects Standard or Modern. Standard remains the default. The stored
theme names keep their meaning as the light, dark and alternate dark choices.
In Modern these are Porcelain, Carbon and Harbor. System uses the same device
preference and dark choice in either style.

Modern can change tabs, controls, type, spacing and the default cursor. It
keeps both panes, shortcuts and the row count at each density. Explicit cursor
and selection preferences take priority. Core still resolves custom accents
under ADR-0227. The default `brass` setting uses the chosen theme's own accent.

Keep the version 1 settings key `ui.background`. Read `soft` as `modern`
without rewriting the file on load. Emit `modern` in snapshots and on save.

## Alternatives considered

- Further palette changes would leave the controls and focus cues unchanged.
- Six independent theme IDs would require a migration for the device's dark
  choice and a new way to choose the light side of System.

## Consequences

### Positive

Changing style preserves theme preferences. Each family can have its own
visual language without changing keyboard behavior.

### Negative

Older clients cannot read `modern`. Ship the core and its clients together.
Switch to Standard before downgrading.

### Neutral

The CLI presents the family names with their stored IDs. The terminal uses
the corresponding colors when it supports 24-bit color and keeps its existing
layout. All six palettes remain subject to the same contrast checks.

## References

- [Desktop theming](../../openspec/specs/desktop-theming/spec.md)
- [Workspace visual contract](../../design/workspace-refresh/VISUAL-CONTRACT.md)
