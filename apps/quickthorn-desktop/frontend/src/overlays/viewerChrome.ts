/**
 * Viewer dialog chrome helpers (viewer-dialog-redesign): the maximize
 * preference's settings round trip, plus the Alt+Enter and header
 * double-click toggle predicates. Extracted as pure functions so they are
 * unit-testable without rendering `ViewerOverlay.tsx` — vitest runs
 * `environment: "node"` (no DOM), so a Solid component can only ever be
 * string-audited (see `viewer.test.ts`'s "ViewerOverlay source shape"
 * tests) — mirrors `wrap_f3`'s read-at-open / update-on-toggle pattern.
 */
import type { Command, QueryResult } from "../generated/api";

export type ViewerSettingsQueryFn = () => Promise<QueryResult>;
export type ViewerDispatchFn = (command: Command) => Promise<QueryResult | null>;

/** Read `viewer.maximized_f3` from the same Settings query the wrap setup uses. */
export async function readMaximizedPreference(query: ViewerSettingsQueryFn): Promise<boolean> {
  const result = await query();
  if (!("Settings" in result)) throw new Error("expected Settings result");
  return result.Settings.viewer.maximized_f3;
}

/**
 * Persist the maximize preference, like `wrap_f3`: fire-and-forget from the
 * caller's perspective, errors logged rather than thrown so a failed write
 * never blocks the UI toggle it followed.
 */
export async function persistMaximized(dispatch: ViewerDispatchFn, value: boolean): Promise<void> {
  try {
    await dispatch({ UpdateSettings: { maximized_f3: value } });
  } catch (err) {
    console.error("update maximized_f3 failed", err);
  }
}

export interface MaximizeShortcutEvent {
  key: string;
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
}

/**
 * Alt+Enter, no Ctrl/Meta — the maximize/restore chord. Unbound in
 * `default.toml` (verified) and only wired while the viewer dialog is
 * modal, so there is no keymap collision to guard against here.
 */
export function isMaximizeShortcut(event: MaximizeShortcutEvent): boolean {
  return event.altKey && !event.ctrlKey && !event.metaKey && event.key === "Enter";
}

export interface DoubleClickTarget {
  closest(selector: string): unknown;
}

/**
 * Header double-click toggles maximize everywhere on the header except its
 * own buttons (maximize toggle, close) — those already act on a single
 * click, and a double-click landing on one would otherwise fire the toggle
 * twice more via bubbling.
 */
export function headerDoubleClickTogglesMaximize(target: DoubleClickTarget): boolean {
  return target.closest("button") == null;
}
