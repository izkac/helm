/**
 * The two buttons on the side of a mouse: back (DOM button 3) and forward
 * (button 4). They run the same core commands as the toolbar arrows, in the
 * pane under the pointer.
 *
 * Linux and macOS webviews get these as scripted `mousedown`/`mouseup` pairs
 * from wry, with no `pointerdown`; WebView2 sends all three. The press decides
 * the pane and whether a dialog or menu is in the way, because a menu that
 * closes on `pointerdown` is already gone by the release. The release runs the
 * command, and cancelling it stops the webview's own page history.
 */
import type { MouseBackButton, PaneRoute, PaneSide } from "../generated/api";

const BACK = 3;
const FORWARD = 4;
/** Left, right and middle: a drag or another click is still going on. */
const MAIN_BUTTONS = 1 | 2 | 4;

/** The minimal mouse-event shape these gestures read. */
export interface SideButtonEvent {
  type: string;
  target: unknown;
  button: number;
  buttons: number;
  preventDefault: () => void;
}

export interface SideButtonHost {
  /** True while a dialog, menu or other overlay owns the input. */
  blocked: () => boolean;
  /** The pane that commands act on when the pointer is not over one. */
  activeSide: () => PaneSide;
  navigate: (side: PaneSide, direction: "back" | "forward") => void;
}

interface Closest {
  closest: (selector: string) => {
    querySelector: (selector: string) => { getAttribute: (name: string) => string | null } | null;
  } | null;
}

/**
 * The pane under the pointer, counting the folder tree beside it. Null over
 * shared chrome, and over Quick View, which previews the active pane's file.
 */
export function sideUnderPointer(target: unknown): PaneSide | null {
  if (target == null || typeof (target as Partial<Closest>).closest !== "function") return null;
  const element = target as Closest;
  if (element.closest(".quick-view-host") != null) return null;
  const side = element.closest(".pane-with-tree")?.querySelector(".pane[data-side]")?.getAttribute("data-side");
  return side === "left" || side === "right" ? side : null;
}

/**
 * The command a side button runs. The Network list, a server's shares and
 * Trash have no parent folder, so there back always means the previous place,
 * as Backspace does.
 */
export function sideButtonCommand(
  direction: "back" | "forward",
  back: MouseBackButton,
  route: PaneRoute["kind"] | undefined,
): string {
  if (direction === "forward") return "nav.history_forward";
  const hasParent = route !== "network" && route !== "server" && route !== "trash";
  return back === "parent" && hasParent ? "nav.parent" : "nav.history_back";
}

export function createSideButtons(host: SideButtonHost) {
  /** The pane each held button will act on; null when its press was refused. */
  const pressed = new Map<number, PaneSide | null>();
  let decidedByPointer: number | null = null;
  const claim = (event: SideButtonEvent): boolean => {
    if (event.button !== BACK && event.button !== FORWARD) return false;
    // Cancelling a `pointerdown` would also suppress the mouse events after it.
    if (event.type !== "pointerdown") event.preventDefault();
    return true;
  };
  return {
    /** Listens to both `pointerdown` and `mousedown`; the first one decides. */
    press(event: SideButtonEvent): void {
      if (!claim(event)) return;
      const alreadyDecided = event.type === "mousedown" && decidedByPointer === event.button;
      decidedByPointer = event.type === "pointerdown" ? event.button : null;
      if (alreadyDecided) return;
      const refused = host.blocked() || (event.buttons & MAIN_BUTTONS) !== 0;
      pressed.set(event.button, refused ? null : sideUnderPointer(event.target) ?? host.activeSide());
    },
    release(event: SideButtonEvent): void {
      if (!claim(event)) return;
      const side = pressed.get(event.button);
      pressed.delete(event.button);
      if (side == null || host.blocked()) return;
      host.navigate(side, event.button === BACK ? "back" : "forward");
    },
  };
}
