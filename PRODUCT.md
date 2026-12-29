# Quickthorn

<!-- impeccable:product-schema 1 -->

## Platform

web

The desktop frontend uses SolidJS inside Tauri 2 on Linux, Windows, and macOS. This platform label describes its UI technology, not a browser-hosted product.

## Product Purpose

Quickthorn is a cross-platform, dual-pane file manager in the spirit of Total Commander. It prioritizes fast file work through the keyboard, without aiming for feature parity.

## Users

The project brief describes keyboard-first file management. More detailed audience research is an open decision.

## Operating Context

Users navigate two directory panes, select files independently of the cursor, and copy or move between panes. Listings, tabs, local and remote locations, file operations, previews, and settings are existing product surfaces.

## Capabilities and Constraints

- Product behavior belongs to the headless Rust core and must be available through quickthorn-cli.
- Frontends hold bounded listing windows. File rows do not animate.
- Total Commander keybindings are the default, with documented deviations.
- Existing row densities are 18, 22, and 26 pixels. Icon sizing is being changed independently in the current working tree.
- Keyboard focus and selected files must remain visually distinct, including in the inactive pane.
- Appearance, Keymap, Tools, and General are the existing settings sections.

## Brand Commitments

Quickthorn is the product name. The shipped identity is Night Quickthorn Mk II, navy and brass with Phosphor icons, recorded in design/identity/DECISION.md. On September 6, 2026 the user approved the three workspace-refresh images and required an exact visual match. design/workspace-refresh/VISUAL-CONTRACT.md records that approved target; PLAN.md and four OpenSpec changes govern implementation. Existing product defaults are not changed by approval of the visuals.

## Evidence on Hand

AGENTS.md supplies the product principles. docs/user-guide.md and apps/quickthorn-desktop/frontend/src contain current capabilities. The archived identity screenshots show the August 2026 shell; they predate the current file-tool and themed-icon changes and are not current screenshots.

## Product Principles

- Keep common file tasks quick to scan and quick to operate.
- Preserve keyboard workflows and independent cursor/selection state.
- Enforce performance budgets and regression coverage.
- Keep presentation changes separate from product behavior.

## Open Decisions

Visual direction is approved. The reference pixel-to-CSS mapping and any measured conflict with existing density or accessibility remain implementation-foundation decisions under the visual contract. No unanswered workflow preference is recorded as a default.
