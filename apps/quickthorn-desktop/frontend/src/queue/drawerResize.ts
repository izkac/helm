/**
 * Bounded drawer height, resizable by pointer and keyboard — task 4.4
 * (OPERATIONS.md "Expanded queue": "default to roughly 40% of the client
 * height and cap it to preserve navigation and several listing rows").
 *
 * Mirrors `panel/splitter.ts`'s pane-splitter state machine (same
 * begin/preview/finish/cancel/key transition shape, same "clamp on every
 * write" discipline) with pixels instead of percent and a live
 * `clientHeight` instead of a fixed percent range — the drawer's usable
 * ceiling depends on the current window height, not a constant.
 */
export const DEFAULT_HEIGHT_RATIO = 0.4;
/** Never let the drawer eat more than 70% of the window, even on a very tall one. */
export const MAX_HEIGHT_RATIO = 0.7;
/** A floor that still fits the sticky header plus a couple of rows. */
export const MIN_DRAWER_HEIGHT_PX = 160;
/** File panes must keep useful rows — never let the drawer's max squeeze them below this. */
export const MIN_PANE_HEIGHT_PX = 200;
/** One keyboard step ~ one comfortable-density row, so Arrow keys feel like moving by a row. */
export const KEYBOARD_HEIGHT_STEP_PX = 24;

/** The tallest the drawer may grow to for a given window height. */
export function maxDrawerHeight(clientHeight: number): number {
  return Math.max(
    MIN_DRAWER_HEIGHT_PX,
    Math.min(clientHeight * MAX_HEIGHT_RATIO, clientHeight - MIN_PANE_HEIGHT_PX),
  );
}

export function clampDrawerHeight(px: number, clientHeight: number): number {
  const max = maxDrawerHeight(clientHeight);
  return Math.min(max, Math.max(MIN_DRAWER_HEIGHT_PX, Math.round(px)));
}

export function defaultDrawerHeight(clientHeight: number): number {
  return clampDrawerHeight(clientHeight * DEFAULT_HEIGHT_RATIO, clientHeight);
}

/** The handle sits at the drawer's top edge; height grows as the pointer moves up (toward the panes). */
export function pointerToDrawerHeight(clientY: number, containerBottom: number, clientHeight: number): number {
  return clampDrawerHeight(containerBottom - clientY, clientHeight);
}

export interface DrawerResizeState {
  livePx: number;
  dragging: boolean;
}

export type DrawerResizeAction =
  | { type: "drag.begin" }
  | { type: "drag.preview"; px: number; clientHeight: number }
  | { type: "drag.finish" }
  | { type: "drag.cancel" }
  | { type: "key"; key: string; clientHeight: number };

export interface PersistHeightEffect {
  type: "persist";
  px: number;
}

export interface DrawerResizeTransition {
  state: DrawerResizeState;
  effect?: PersistHeightEffect;
}

function keyboardHeight(current: number, key: string, clientHeight: number): number | undefined {
  switch (key) {
    case "ArrowUp":
      return clampDrawerHeight(current + KEYBOARD_HEIGHT_STEP_PX, clientHeight);
    case "ArrowDown":
      return clampDrawerHeight(current - KEYBOARD_HEIGHT_STEP_PX, clientHeight);
    case "Home":
      return MIN_DRAWER_HEIGHT_PX;
    case "End":
      return maxDrawerHeight(clientHeight);
    case "Enter":
      return defaultDrawerHeight(clientHeight);
    default:
      return undefined;
  }
}

export function transitionDrawerResize(
  state: DrawerResizeState,
  action: DrawerResizeAction,
): DrawerResizeTransition {
  switch (action.type) {
    case "drag.begin":
      return { state: { ...state, dragging: true } };
    case "drag.preview":
      if (!state.dragging) return { state };
      return {
        state: { livePx: clampDrawerHeight(action.px, action.clientHeight), dragging: true },
      };
    case "drag.finish":
    case "drag.cancel":
      if (!state.dragging) return { state };
      return {
        state: { ...state, dragging: false },
        effect: { type: "persist", px: state.livePx },
      };
    case "key": {
      const livePx = keyboardHeight(state.livePx, action.key, action.clientHeight);
      if (livePx === undefined) return { state };
      return {
        state: { ...state, livePx },
        effect: { type: "persist", px: livePx },
      };
    }
  }
}
