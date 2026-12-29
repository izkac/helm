/**
 * Retry focusing a settings control until `[data-setting-id]` exists.
 *
 * Search activation mounts a section that may still be showing Loading…
 * (Appearance/Tools/General hide controls behind async queries). A single
 * animation frame is not "after mount" of that work, so we keep querying.
 */

export interface FocusSettingClock {
  /** Queue the next attempt (rAF in the overlay; a push() in tests). */
  schedule(cb: () => void): void;
}

/** ~1s at 60fps — enough for a settings query; then stop, do not throw. */
export const DEFAULT_FOCUS_SETTING_ATTEMPTS = 60;

export const rafFocusClock: FocusSettingClock = {
  schedule(cb) {
    requestAnimationFrame(cb);
  },
};

type Focusable = { focus(): void };

function isFocusable(value: unknown): value is Focusable {
  return !!value && typeof (value as Focusable).focus === "function";
}

export function focusSettingWhenPresent(
  root: { querySelector(selector: string): unknown } | null | undefined,
  id: string,
  clock: FocusSettingClock,
  maxAttempts = DEFAULT_FOCUS_SETTING_ATTEMPTS,
): void {
  let attempts = 0;
  const selector = `[data-setting-id="${id}"]`;

  const attempt = () => {
    attempts += 1;
    const target = root?.querySelector(selector);
    if (isFocusable(target)) {
      target.focus();
      return;
    }
    if (attempts >= maxAttempts) return;
    clock.schedule(attempt);
  };

  attempt();
}
