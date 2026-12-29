/** Text generation must run before any shortcut resolver claims the key. */
export interface TextInputKeyEvent {
  key: string;
  code?: string;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey?: boolean;
  metaKey?: boolean;
  isComposing?: boolean;
  keyCode?: number;
  target?: unknown;
  getModifierState?: (key: string) => boolean;
}

export function isTextEntryKey(event: TextInputKeyEvent, composing = false): boolean {
  // Ctrl (without AltGr) on a dead key composes nothing; it is a shortcut.
  const dead = event.key === "Dead" && (!event.ctrlKey || event.altKey);
  if (composing || event.isComposing || event.keyCode === 229 || dead || event.key === "Process") return true;
  if (event.metaKey || [...event.key].length !== 1) return false;
  const altGraph = event.getModifierState?.("AltGraph") === true || (event.ctrlKey && event.altKey);
  return altGraph && isEditableTarget(event.target);
}

export function isEditableTarget(target: unknown): boolean {
  if (typeof target !== "object" || target === null) return false;
  const element = target as { tagName?: unknown; isContentEditable?: unknown; closest?: (selector: string) => unknown };
  const tag = typeof element.tagName === "string" ? element.tagName.toUpperCase() : "";
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
  if (element.isContentEditable === true) return true;
  return typeof element.closest === "function" && element.closest("[contenteditable]") !== null;
}
