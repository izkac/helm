import { invoke } from "@tauri-apps/api/core";

export const CONTEXT_MENU_AUTORUN_FILE_A = "quickthorn-context-menu-autorun-a.txt";
export const CONTEXT_MENU_AUTORUN_FILE_B = "quickthorn-context-menu-autorun-b.txt";

export interface ContextMenuAutorunObservation {
  initialCursorPath: string | null;
  targetPath: string | null;
  cursorBeforeAction: string | null;
  viewPathAfterAction: string | null;
}

export function contextMenuAutorunSucceeded(
  observed: ContextMenuAutorunObservation,
): boolean {
  return (
    observed.targetPath !== null &&
    observed.initialCursorPath !== observed.targetPath &&
    observed.cursorBeforeAction === observed.targetPath &&
    observed.viewPathAfterAction === observed.targetPath
  );
}

export async function contextMenuAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("context_menu_autorun_requested");
  } catch {
    return false;
  }
}

export async function reportContextMenuResult(
  observed: ContextMenuAutorunObservation,
): Promise<void> {
  await invoke("report_context_menu_result", {
    ok: contextMenuAutorunSucceeded(observed),
    initialCursorPath: observed.initialCursorPath,
    targetPath: observed.targetPath,
    cursorBeforeAction: observed.cursorBeforeAction,
    viewPathAfterAction: observed.viewPathAfterAction,
  }).catch((err: unknown) => {
    console.error("could not deliver the context-menu autorun result", err);
  });
}
