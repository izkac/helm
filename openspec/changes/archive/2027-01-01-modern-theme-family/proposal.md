## Why

Changes to Soft kept the same tab, cursor and listing design. Users wanted a choice between the existing workspace and three independently designed alternatives.

## What Changes

- Replace Background with Style above the theme choices. Keep Standard as the default. Modern offers Porcelain, Carbon, Harbor and System.
- Preserve the visible file count, input behavior, custom appearance options and settings keys. Accept older Soft settings.

## Capabilities

### Modified Capabilities

- `desktop-theming` defines the approved workspaces.
- `desktop-config-ui` names the active family throughout the picker.
- `settings-store` supports migration and CLI round trips.
- `quickthorn-tui` maps the new family to terminal colors.

## Impact

Deploy core, CLI, terminal and desktop together. Snapshots emit `modern` for the previous `soft` value. The settings file stays at version 1.

## Decision record

[ADR-0229](../../../../docs/adr/0229-style-selects-a-workspace-family.md) records how Style selects a family of workspaces.
