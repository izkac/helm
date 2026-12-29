export interface ContextMenuKeyboardState {
  focusedIndex: number | null;
}

export type ContextMenuKeyboardRequest =
  | { type: "activate"; index: number }
  | { type: "close"; restoreFocus: true };

export interface ContextMenuKeyboardResult {
  state: ContextMenuKeyboardState;
  request: ContextMenuKeyboardRequest | null;
}

export function openContextMenuController(itemCount: number): ContextMenuKeyboardState {
  return { focusedIndex: itemCount > 0 ? 0 : null };
}

function moveFocus(current: number | null, delta: number, itemCount: number): number | null {
  if (itemCount <= 0) return null;
  const index = current ?? 0;
  return (index + delta + itemCount) % itemCount;
}

/** Map one menu key to the next focus index or a request for the component. */
export function handleContextMenuKey(
  state: ContextMenuKeyboardState,
  key: string,
  itemCount: number,
): ContextMenuKeyboardResult {
  if (key === "Escape") {
    return { state, request: { type: "close", restoreFocus: true } };
  }
  if ((key === "Enter" || key === " ") && state.focusedIndex != null) {
    return { state, request: { type: "activate", index: state.focusedIndex } };
  }
  if (itemCount <= 0) return { state, request: null };

  switch (key) {
    case "ArrowDown":
      return {
        state: { focusedIndex: moveFocus(state.focusedIndex, 1, itemCount) },
        request: null,
      };
    case "ArrowUp":
      return {
        state: { focusedIndex: moveFocus(state.focusedIndex, -1, itemCount) },
        request: null,
      };
    case "Home":
      return { state: { focusedIndex: 0 }, request: null };
    case "End":
      return { state: { focusedIndex: itemCount - 1 }, request: null };
    default:
      return { state, request: null };
  }
}
