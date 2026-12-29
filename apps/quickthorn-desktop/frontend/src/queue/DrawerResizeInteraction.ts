/**
 * Pointer/keyboard orchestration for the drawer's resize handle — mirrors
 * `panel/PaneSplitterInteraction.ts` exactly (same pointer-capture/filter
 * discipline, same key contract), swapped from horizontal percent to
 * vertical pixels. Kept as a separate pure module for the same reason the
 * splitter's is: testable without a real DOM (`DrawerResizeInteraction.
 * test.ts`), the actual `<div>` in `JobPanel.tsx` only wires these five
 * handlers to DOM events.
 */
import {
  pointerToDrawerHeight,
  transitionDrawerResize,
  type DrawerResizeState,
} from "./drawerResize";

export interface DrawerResizePointerTarget {
  parentElement: {
    getBoundingClientRect: () => { bottom: number };
  } | null;
  setPointerCapture: (pointerId: number) => void;
  hasPointerCapture: (pointerId: number) => boolean;
  releasePointerCapture: (pointerId: number) => void;
}

export interface DrawerResizePointerEvent {
  button: number;
  pointerId: number;
  clientY: number;
  currentTarget: DrawerResizePointerTarget;
}

export interface DrawerResizeKeyboardEvent {
  key: string;
  preventDefault: () => void;
}

interface DrawerResizeInteractionOptions {
  getValue: () => number;
  getClientHeight: () => number;
  onPreview: (px: number) => void;
  onComplete: (px: number) => void;
}

export function createDrawerResizeInteraction(options: DrawerResizeInteractionOptions) {
  let activePointerId: number | null = null;
  let dragState: DrawerResizeState = { livePx: options.getValue(), dragging: false };

  function previewPointer(event: DrawerResizePointerEvent): number | null {
    const container = event.currentTarget.parentElement;
    if (!container) return null;
    const rect = container.getBoundingClientRect();
    const clientHeight = options.getClientHeight();
    const px = pointerToDrawerHeight(event.clientY, rect.bottom, clientHeight);
    dragState = transitionDrawerResize(dragState, { type: "drag.preview", px, clientHeight }).state;
    return dragState.livePx;
  }

  function finishPointer(
    target: DrawerResizePointerTarget,
    pointerId: number,
    action: { type: "drag.finish" } | { type: "drag.cancel" },
  ): void {
    if (pointerId !== activePointerId) return;
    activePointerId = null;
    if (target.hasPointerCapture(pointerId)) {
      target.releasePointerCapture(pointerId);
    }
    const transition = transitionDrawerResize(dragState, action);
    dragState = transition.state;
    if (transition.effect) options.onComplete(transition.effect.px);
  }

  function onPointerDown(event: DrawerResizePointerEvent): void {
    if (event.button !== 0 || activePointerId !== null) return;
    activePointerId = event.pointerId;
    dragState = transitionDrawerResize(
      { livePx: options.getValue(), dragging: false },
      { type: "drag.begin" },
    ).state;
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function onPointerMove(event: DrawerResizePointerEvent): void {
    if (event.pointerId !== activePointerId) return;
    const px = previewPointer(event);
    if (px !== null) options.onPreview(px);
  }

  function onPointerUp(event: DrawerResizePointerEvent): void {
    if (event.pointerId !== activePointerId) return;
    const px = previewPointer(event);
    if (px !== null) options.onPreview(px);
    finishPointer(event.currentTarget, event.pointerId, { type: "drag.finish" });
  }

  function onPointerCancel(event: DrawerResizePointerEvent): void {
    finishPointer(event.currentTarget, event.pointerId, { type: "drag.cancel" });
  }

  function onKeyDown(event: DrawerResizeKeyboardEvent): void {
    const clientHeight = options.getClientHeight();
    const transition = transitionDrawerResize(
      { livePx: options.getValue(), dragging: false },
      { type: "key", key: event.key, clientHeight },
    );
    if (!transition.effect) return;
    event.preventDefault();
    options.onPreview(transition.state.livePx);
    options.onComplete(transition.effect.px);
  }

  return { onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onKeyDown };
}
