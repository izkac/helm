import {
  pointerToSplitPercent,
  transitionSplitter,
  type SplitterState,
} from "./splitter";

export interface SplitterPointerTarget {
  parentElement: {
    getBoundingClientRect: () => { left: number; width: number };
  } | null;
  setPointerCapture: (pointerId: number) => void;
  hasPointerCapture: (pointerId: number) => boolean;
  releasePointerCapture: (pointerId: number) => void;
}

export interface SplitterPointerEvent {
  button: number;
  pointerId: number;
  clientX: number;
  currentTarget: SplitterPointerTarget;
}

export interface SplitterKeyboardEvent {
  key: string;
  preventDefault: () => void;
  stopPropagation: () => void;
}

interface PaneSplitterInteractionOptions {
  getValue: () => number;
  onPreview: (percent: number) => void;
  onComplete: (percent: number) => void;
}

export function createPaneSplitterInteraction(
  options: PaneSplitterInteractionOptions,
) {
  let activePointerId: number | null = null;
  let dragState: SplitterState = {
    livePercent: options.getValue(),
    dragging: false,
  };

  function previewPointer(event: SplitterPointerEvent): number | null {
    const container = event.currentTarget.parentElement;
    if (!container) return null;
    const rect = container.getBoundingClientRect();
    const percent = pointerToSplitPercent(event.clientX, rect.left, rect.width);
    dragState = transitionSplitter(dragState, {
      type: "drag.preview",
      percent,
    }).state;
    return dragState.livePercent;
  }

  function finishPointer(
    target: SplitterPointerTarget,
    pointerId: number,
    action: { type: "drag.finish" } | { type: "drag.cancel" },
  ): void {
    if (pointerId !== activePointerId) return;
    activePointerId = null;
    if (target.hasPointerCapture(pointerId)) {
      target.releasePointerCapture(pointerId);
    }
    const transition = transitionSplitter(dragState, action);
    dragState = transition.state;
    if (transition.effect) options.onComplete(transition.effect.percent);
  }

  function onPointerDown(event: SplitterPointerEvent): void {
    if (event.button !== 0 || activePointerId !== null) return;
    activePointerId = event.pointerId;
    dragState = transitionSplitter(
      { livePercent: options.getValue(), dragging: false },
      { type: "drag.begin" },
    ).state;
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function onPointerMove(event: SplitterPointerEvent): void {
    if (event.pointerId !== activePointerId) return;
    const percent = previewPointer(event);
    if (percent !== null) options.onPreview(percent);
  }

  function onPointerUp(event: SplitterPointerEvent): void {
    if (event.pointerId !== activePointerId) return;
    const percent = previewPointer(event);
    if (percent !== null) options.onPreview(percent);
    finishPointer(event.currentTarget, event.pointerId, {
      type: "drag.finish",
    });
  }

  function onPointerCancel(event: SplitterPointerEvent): void {
    finishPointer(event.currentTarget, event.pointerId, {
      type: "drag.cancel",
    });
  }

  function onKeyDown(event: SplitterKeyboardEvent): void {
    const transition = transitionSplitter(
      { livePercent: options.getValue(), dragging: false },
      { type: "key", key: event.key },
    );
    if (!transition.effect) return;
    event.preventDefault();
    // The window's shortcuts must not see it too: Enter would open the file
    // under the cursor.
    event.stopPropagation();
    options.onPreview(transition.state.livePercent);
    options.onComplete(transition.effect.percent);
  }

  /** UX-24: double-click restores the even split and persists it. */
  function onDoubleClick(): void {
    const transition = transitionSplitter(dragState, { type: "reset" });
    dragState = transition.state;
    options.onPreview(transition.state.livePercent);
    if (transition.effect) options.onComplete(transition.effect.percent);
  }

  return {
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onKeyDown,
    onDoubleClick,
  };
}
