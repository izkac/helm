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
  fallbackId?: string,
): void {
  let attempts = 0;
  const find = (settingId: string) => root?.querySelector(`[data-setting-id="${settingId}"]`);

  const attempt = () => {
    attempts += 1;
    const target = find(id) ?? (fallbackId ? find(fallbackId) : null);
    // A disabled control (its group is still loading) cannot take focus yet.
    const element = target as Partial<Element> | null | undefined;
    if (isFocusable(target) && !element?.matches?.(":disabled")) {
      // A closed group would keep the control out of sight.
      for (let group = element?.closest?.("details"); group; group = group.parentElement?.closest("details")) {
        group.open = true;
      }
      target.focus();
      return;
    }
    if (attempts >= maxAttempts) return;
    clock.schedule(attempt);
  };

  attempt();
}
