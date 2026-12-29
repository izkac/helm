/**
 * Pure model for toolbar command activation (workspace-shell-redesign).
 *
 * A toolbar button is rendered once but clicked later; the pane that was
 * active when Solid last rendered the button is not necessarily the pane
 * that is active when the user actually clicks it (a fn-bar/chord/context
 * action can flip `active_side` in between). The activation function this
 * module builds must therefore read the active pane fresh at click time and
 * dispatch through the caller's own gateway call — never memoize the pane at
 * render time.
 *
 * Real caller: `main.tsx` builds the one production instance around
 * `resolveActiveSide` (the same accessor `focusPaneRows`/`captureClipboardAction`
 * already use) and `dispatchToolbarCommand` (`toolbarPaneDispatch.ts`), and
 * `activateShellCommand` — the fn-bar's own dispatch path — calls through it,
 * so every chrome activation, not only the toolbar's, now resolves its pane
 * at click time.
 *
 * Scope note: `toolbarActivation.test.ts` proves this pure factory reads
 * `resolveActiveSide()` at call time, not once at creation. It cannot catch
 * the realistic Solid-level version of the same bug — a component that
 * builds `resolveActiveSide` from an already-captured (render-time) value
 * before ever passing it in here, so this factory faithfully re-reads a
 * closure that was stale from the start. That case is a wiring bug in the
 * Solid component, not this model, and belongs to task 2.2's adversarial
 * context-overlap tests (desktop-shell spec: "Concurrent pane action cannot
 * redirect a toolbar operation") — see `toolbarPaneDispatch.test.ts`. Do not
 * read this module's tests as covering that scenario.
 */
import type { PaneSide } from "../generated/api";

export interface ToolbarActivationDeps<T> {
  /** Read the currently active pane; must be called at activation time. */
  resolveActiveSide: () => PaneSide;
  /** Dispatch through the existing workspace-wide gateway for the resolved pane. */
  dispatch: (pane: PaneSide, id: string) => Promise<T>;
}

/**
 * Build a toolbar button's activation handler. The returned function must
 * call `deps.resolveActiveSide()` each time it runs, not once when this
 * factory is called.
 */
export function createToolbarActivation<T>(
  deps: ToolbarActivationDeps<T>,
): (id: string) => Promise<T> {
  return (id) => deps.dispatch(deps.resolveActiveSide(), id);
}
