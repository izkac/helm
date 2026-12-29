/**
 * Pane background pointer gestures — clicks in the scroller that hit no row.
 *
 * Rows own their own press, click, drag-arm and context menu. Everything else
 * inside the scroller (the blank space below the rows, or an empty pane's
 * placeholder) is background. A click counts as background only when its
 * press started there too: a press on a row that is released over blank space
 * lands its `click` on the shared scroller, and that must stay a row gesture.
 */

const ROW_SELECTOR = ".row";

interface ClosestTarget {
  closest: (selector: string) => unknown;
}

/** The minimal mouse-event shape these gestures read. */
export interface PanePointerEvent {
  target: unknown;
  button: number;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

export interface PaneBackgroundPointer {
  /** A press; answers `"menu"` when a right press on background opens the folder menu. */
  mouseDown: (event: PanePointerEvent) => "menu" | null;
  /** A release; a right release ends the press that may have opened the menu. */
  mouseUp: (event: PanePointerEvent) => void;
  /** Whether this click is a plain left click that started and ended on background. */
  click: (event: PanePointerEvent) => boolean;
  /** Whether a native `contextmenu` on background still needs to open the menu. */
  contextMenu: (event: PanePointerEvent) => boolean;
}

/** True for a DOM node inside the scroller that is not inside a row. */
export function isPaneBackgroundTarget(target: unknown): boolean {
  if (target == null || typeof (target as Partial<ClosestTarget>).closest !== "function") {
    return false;
  }
  return (target as ClosestTarget).closest(ROW_SELECTOR) == null;
}

/** One pane's background gesture state, mirroring the rows' right-press rule. */
export function createPaneBackgroundPointer(): PaneBackgroundPointer {
  let leftPressOnBackground = false;
  let menuOpenedByPress = false;
  return {
    mouseDown(event) {
      const background = isPaneBackgroundTarget(event.target);
      if (event.button === 0) {
        leftPressOnBackground = background;
        return null;
      }
      if (event.button === 2 && background) {
        menuOpenedByPress = true;
        return "menu";
      }
      return null;
    },
    mouseUp(event) {
      if (event.button === 2) menuOpenedByPress = false;
    },
    click(event) {
      const armed = leftPressOnBackground;
      leftPressOnBackground = false;
      return (
        armed &&
        event.button === 0 &&
        isPaneBackgroundTarget(event.target) &&
        !event.ctrlKey &&
        !event.shiftKey &&
        !event.altKey &&
        !event.metaKey
      );
    },
    contextMenu(event) {
      if (!isPaneBackgroundTarget(event.target)) return false;
      if (menuOpenedByPress) {
        menuOpenedByPress = false;
        return false;
      }
      return true;
    },
  };
}
