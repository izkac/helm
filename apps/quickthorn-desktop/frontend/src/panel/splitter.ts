export const MIN_SPLIT_PERCENT = 25;
export const MAX_SPLIT_PERCENT = 75;
export const DEFAULT_SPLIT_PERCENT = 50;
export const KEYBOARD_SPLIT_STEP = 2;

export interface SplitterState {
  livePercent: number;
  dragging: boolean;
}

export type SplitterAction =
  | { type: "drag.begin" }
  | { type: "drag.preview"; percent: number }
  | { type: "drag.finish" }
  | { type: "drag.cancel" }
  | { type: "key"; key: string }
  /** Double-click on the splitter (UX-24): back to 50/50, persisted like a drag. */
  | { type: "reset" };

export interface PersistSplitEffect {
  type: "persist";
  percent: number;
}

export interface SplitterTransition {
  state: SplitterState;
  effect?: PersistSplitEffect;
}

function clampSplitPercent(percent: number): number {
  return Math.min(
    MAX_SPLIT_PERCENT,
    Math.max(MIN_SPLIT_PERCENT, Math.round(percent)),
  );
}

export function pointerToSplitPercent(
  clientX: number,
  containerLeft: number,
  containerWidth: number,
): number {
  if (containerWidth <= 0) {
    throw new RangeError("splitter container width must be positive");
  }

  return clampSplitPercent(((clientX - containerLeft) / containerWidth) * 100);
}

function keyboardPercent(current: number, key: string): number | undefined {
  switch (key) {
    case "ArrowLeft":
      return clampSplitPercent(current - KEYBOARD_SPLIT_STEP);
    case "ArrowRight":
      return clampSplitPercent(current + KEYBOARD_SPLIT_STEP);
    case "Home":
      return MIN_SPLIT_PERCENT;
    case "End":
      return MAX_SPLIT_PERCENT;
    case "Enter":
      return DEFAULT_SPLIT_PERCENT;
    default:
      return undefined;
  }
}

export function transitionSplitter(
  state: SplitterState,
  action: SplitterAction,
): SplitterTransition {
  switch (action.type) {
    case "drag.begin":
      return { state: { ...state, dragging: true } };
    case "drag.preview":
      if (!state.dragging) return { state };
      return {
        state: {
          livePercent: clampSplitPercent(action.percent),
          dragging: true,
        },
      };
    case "drag.finish":
    case "drag.cancel":
      if (!state.dragging) return { state };
      return {
        state: { ...state, dragging: false },
        effect: { type: "persist", percent: state.livePercent },
      };
    case "reset":
      return {
        state: { livePercent: DEFAULT_SPLIT_PERCENT, dragging: false },
        effect: { type: "persist", percent: DEFAULT_SPLIT_PERCENT },
      };
    case "key": {
      const livePercent = keyboardPercent(state.livePercent, action.key);
      if (livePercent === undefined) return { state };
      return {
        state: { ...state, livePercent },
        effect: { type: "persist", percent: livePercent },
      };
    }
  }
}
