import type { WindowResult } from "../generated/api";

const MODIFIER_KEYS = new Set([
  "Shift",
  "Control",
  "Alt",
  "Meta",
  "AltGraph",
  "CapsLock",
  "NumLock",
  "ScrollLock",
]);

const TEXT_EDIT_CTRL_KEYS = new Set(["a", "c", "x", "v", "z", "y"]);

const HORIZONTAL_TEXT_NAV_KEYS = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);

export interface QuickFilterKeyLike {
  key: string;
  code?: string;
  location?: number;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  metaKey: boolean;
  repeat?: boolean;
  isComposing?: boolean;
  getModifierState?: (keyArg: string) => boolean;
}

/**
 * Decide whether a keydown in the Quick Filter input should commit the filter,
 * return focus to the file list, and forward to normal file/folder navigation
 * and operations instead of being trapped by the `<input>`.
 *
 * Text-editing keys (printable characters, AltGr characters, Backspace,
 * plain/Ctrl Delete, Left/Right/Home/End text caret moves, Ctrl+A/C/X/V/Z/Y,
 * Escape, and bare modifiers) stay in the filter input. Everything else —
 * Enter, Up/Down/PageUp/PageDown, Insert, Tab, ContextMenu, F1-F12,
 * Shift+Delete, Alt+Left/Right, and workspace Ctrl/Alt shortcuts — forwards
 * immediately so Quick Filter never blocks navigation or file operations.
 */
export function shouldForwardQuickFilterKey(event: QuickFilterKeyLike): boolean {
  if (event.isComposing) return false;
  if (MODIFIER_KEYS.has(event.key) || event.key === "Escape" || event.key === "Dead" || event.key === "Process") {
    return false;
  }

  // Always forward list navigation, activation, selection, pane switching,
  // context menu, and function keys (F1-F12) regardless of modifiers.
  if (
    event.key === "Enter" ||
    event.key === "ArrowDown" ||
    event.key === "ArrowUp" ||
    event.key === "PageDown" ||
    event.key === "PageUp" ||
    event.key === "Insert" ||
    event.key === "Tab" ||
    event.key === "ContextMenu" ||
    /^F([1-9]|1[0-2])$/.test(event.key)
  ) {
    return true;
  }

  // Alt+Left / Alt+Right navigate folder history; plain/Shift/Ctrl Left/Right/Home/End edit text.
  if (HORIZONTAL_TEXT_NAV_KEYS.has(event.key)) {
    return event.altKey || event.metaKey;
  }

  // Backspace edits filter text (unless Alt/Meta modified).
  if (event.key === "Backspace") {
    return event.altKey || event.metaKey;
  }

  // Plain or Ctrl+Delete edits filter text; Shift+Delete (permanent delete) forwards.
  if (event.key === "Delete") {
    return event.shiftKey || event.altKey || event.metaKey;
  }

  const isSingleChar = [...event.key].length === 1;
  const isAltGraph =
    event.getModifierState?.("AltGraph") === true || (event.ctrlKey && event.altKey);

  // Plain typing or AltGr character entry stays in the filter input.
  if (isSingleChar && ((!event.ctrlKey && !event.altKey && !event.metaKey) || (isAltGraph && !event.metaKey))) {
    return false;
  }

  // Keep standard text-box Ctrl+A/C/X/V/Z/Y inside the filter input.
  if (
    isSingleChar &&
    event.ctrlKey &&
    !event.altKey &&
    !event.metaKey &&
    !event.shiftKey &&
    TEXT_EDIT_CTRL_KEYS.has(event.key.toLowerCase())
  ) {
    return false;
  }

  // Any remaining Ctrl/Alt/Meta shortcut (Ctrl+Q, Ctrl+P, Ctrl+D, Ctrl+H, Ctrl+R, etc.) forwards.
  return event.ctrlKey || event.altKey || event.metaKey;
}

const KEEP_FILTER_FOCUS_NAV_KEYS = new Set([
  "ArrowDown",
  "ArrowUp",
  "PageDown",
  "PageUp",
  "Insert",
]);

/**
 * Whether a forwarded Quick Filter key should keep keyboard focus inside the
 * filter input after moving or marking rows in the filtered list.
 *
 * Vertical list navigation (`ArrowUp`/`ArrowDown`/`PageUp`/`PageDown`, with or
 * without `Shift` for range selection) and `Insert` let the user walk or mark
 * filtered matches and keep typing or backspacing to narrow the filter further.
 * Action and pane-leaving keys (`Enter`, `Tab`, `F1`–`F12`, `Shift+Delete`,
 * `ContextMenu`, `Alt+Down`, `Ctrl+…`) hand focus to the list.
 */
export function shouldKeepQuickFilterFocus(event: QuickFilterKeyLike): boolean {
  return (
    KEEP_FILTER_FOCUS_NAV_KEYS.has(event.key) &&
    !event.ctrlKey &&
    !event.altKey &&
    !event.metaKey
  );
}

/** Build a bubbling synthetic KeyboardEvent preserving key/code/modifiers when
 *  forwarding a key from the Quick Filter input to the focused row scroller. */
export function cloneForwardedKeyEvent(event: KeyboardEvent): KeyboardEvent {
  return new KeyboardEvent("keydown", {
    key: event.key,
    code: event.code,
    location: event.location,
    ctrlKey: event.ctrlKey,
    shiftKey: event.shiftKey,
    altKey: event.altKey,
    metaKey: event.metaKey,
    repeat: event.repeat,
    bubbles: true,
    cancelable: true,
    composed: true,
  });
}

/** Match copy derived only from the committed filter and displayed bounded window. */
export function filterMatchStatus(committedFilter: string | null, window: WindowResult | null): string {
  return committedFilter != null && committedFilter.length > 0 && window != null
    ? `${window.total} matches`
    : "";
}

/** Pure duplicate gate: the callback runs exactly once per changed message. */
export function createStatusController(write: (message: string) => void) {
  let current = "";
  let work = 0;
  return {
    publish(message: string): boolean {
      if (message === current) return false;
      current = message;
      work += 1;
      write(message);
      return true;
    },
    workCount: () => work,
  };
}
