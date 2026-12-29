/**
 * The toolbar's per-activation dispatch (workspace-shell-redesign task 2.2).
 *
 * Every toolbar command except `panel.drive_menu` resolves its target pane
 * implicitly, against core's own current active side — exactly like the
 * fn-bar, palette and chord paths already do, so `routeShellActivation`
 * (`shellCommandRoute.ts`) is the right fallback and nothing about their
 * behavior changes here. `panel.drive_menu` alone takes an explicit
 * `PaneArgs { pane }` (catalog.rs), so the toolbar's pane-agnostic Locations
 * button must resolve and carry a pane the same way the existing per-pane
 * drive-menu button does (`driveMenuFor`, `main.tsx`) — shell-inventory.md
 * §1.7's "both paths must resolve the active pane identically".
 *
 * Real caller: `main.tsx`'s `activateShellCommand` calls
 * `createActivateAtResolvedPane` below, so `pane` is always the value
 * `createToolbarActivation` resolved fresh at the click that triggered this
 * call — a plain parameter, never re-read from a live signal inside this
 * function or `driveMenuFor` — which is what keeps a concurrent pane-context
 * change from redirecting an activation already in flight (desktop-shell
 * spec: "Concurrent pane action cannot redirect a toolbar operation"; proven
 * in `toolbarPaneDispatch.test.ts`).
 *
 * `createActivateAtResolvedPane` (not `createToolbarActivation` directly) is
 * what main.tsx calls: main.tsx already imports the gateway's own `dispatch`
 * (`coreCommandGateway.ts`) under that exact name, and `ToolbarActivationDeps`
 * requires a same-named `dispatch` field — composing it here keeps that
 * identifier out of main.tsx entirely, so the AST command-boundary audit
 * (`core-command-boundary-audit.mjs`) never mistakes this module's `dispatch`
 * *property* for a reference to the imported gateway *function*.
 *
 * Because this composition — not a new call site — is what every caller of
 * `activateShellCommand` (fn-bar, palette, context menu, now the toolbar)
 * shares, `core-command-boundary.inventory.json` regenerates byte-for-byte
 * (line/column shifts only): the toolbar reuses `driveMenuFor` and
 * `routeShellActivation`, it adds no new gateway call site for task 2.2's
 * inventory update to record.
 *
 * `driveMenuFor` itself has no try/catch (`main.tsx`), and this composition
 * is reached through `void activateShellCommand(id)` at three of its four
 * call sites — so a `panel.drive_menu` failure must be caught *here*, not
 * left to reject past `createToolbarActivation`, or it becomes an unhandled
 * promise rejection with no user-visible message on the one path every
 * shell surface shares (fix round 1, review finding "shared dispatch path
 * lost its error containment").
 */
import type { PaneSide } from "../generated/api";
import { createToolbarActivation } from "./toolbarActivation";

export interface ToolbarPaneDispatchDeps {
  /** The shared execute-then-shell-overlay path the fn-bar and palette use. */
  routeShellActivation: (id: string) => Promise<unknown>;
  /** The one PaneArgs command the toolbar issues; needs an explicit pane. */
  driveMenuFor: (pane: PaneSide) => Promise<void>;
  /**
   * Surface a `driveMenuFor` failure the same way `routeShellCommand`'s
   * `onFailed` surfaces every other command failure on the shared path
   * (a user-visible message) — `driveMenuFor` has no containment of its
   * own, so without this every `void`-dispatched caller (fn-bar, palette,
   * context menu, toolbar) would turn a transport/core failure into a
   * silent, unhandled rejection instead.
   */
  onDriveMenuFailed: (message: string) => void;
}

export function dispatchToolbarCommand(
  pane: PaneSide,
  id: string,
  deps: ToolbarPaneDispatchDeps,
): Promise<unknown> {
  if (id === "panel.drive_menu") {
    return deps.driveMenuFor(pane).catch((err: unknown) => {
      deps.onDriveMenuFailed(err instanceof Error ? err.message : String(err));
    });
  }
  return deps.routeShellActivation(id);
}

export interface ActivateAtResolvedPaneDeps extends ToolbarPaneDispatchDeps {
  /** Read the currently active pane; called fresh at every activation. */
  resolveActiveSide: () => PaneSide;
}

/** The exact composition `main.tsx` wires into `<Toolbar onActivate>`. */
export function createActivateAtResolvedPane(
  deps: ActivateAtResolvedPaneDeps,
): (id: string) => Promise<unknown> {
  return createToolbarActivation<unknown>({
    resolveActiveSide: deps.resolveActiveSide,
    dispatch: (pane, id) => dispatchToolbarCommand(pane, id, deps),
  });
}
