import { displayPathText } from "../nativePath";
import type { Query, QueryResult, UndoInfo, UndoState } from "../generated/api";

export interface UndoPresentation {
  enabled: boolean;
  explanation: string;
}

export function operationName(label: string | null | undefined): string {
  const trimmed = label?.trim();
  if (!trimmed) return "last file action";
  return `${trimmed.charAt(0).toUpperCase()}${trimmed.slice(1)}`;
}

/** What differs between the two halves of the one global undo action. */
interface StepCopy {
  verb: "Undo" | "Redo";
  shortcut: string;
  empty: string;
  busy: string;
  unavailable: string;
}

const UNDO_COPY: StepCopy = {
  verb: "Undo",
  shortcut: "Ctrl+Z",
  empty: "Nothing to undo",
  busy: "Wait for file work to finish before undoing",
  unavailable: "This action cannot be undone",
};

const REDO_COPY: StepCopy = {
  verb: "Redo",
  shortcut: "Ctrl+Y",
  empty: "Nothing to redo",
  busy: "Wait for file work to finish before redoing",
  unavailable: "This action cannot be redone",
};

/** One side of the stack as core reports it; `undefined` until the first query. */
interface StepStatus {
  state: UndoState;
  label: string | null | undefined;
  reason: string | null | undefined;
}

function stepPresentation(copy: StepCopy, status: StepStatus | undefined): UndoPresentation {
  if (status === undefined) {
    return { enabled: false, explanation: `${copy.verb} status loading` };
  }
  if (status.state === "Ready") {
    return { enabled: true, explanation: `${copy.verb} ${operationName(status.label)} (${copy.shortcut})` };
  }
  const coreReason = status.reason?.trim();
  if (coreReason) return { enabled: false, explanation: displayPathText(coreReason) };
  switch (status.state) {
    case "Empty":
      return { enabled: false, explanation: copy.empty };
    case "Busy":
      return { enabled: false, explanation: copy.busy };
    case "Unavailable":
      return { enabled: false, explanation: copy.unavailable };
  }
}

function undoStatus(undo: UndoInfo | undefined): StepStatus | undefined {
  return undo && { state: undo.state, label: undo.operation_label, reason: undo.disabled_reason };
}

/** The redo half of the same answer. Older payloads without it read as Empty. */
function redoStatus(undo: UndoInfo | undefined): StepStatus | undefined {
  return undo && { state: undo.redo_state ?? "Empty", label: undo.redo_operation_label, reason: undo.redo_disabled_reason };
}

/** Project the bounded core status into the icon's visible and spoken state. */
export function undoPresentation(undo: UndoInfo | undefined): UndoPresentation {
  return stepPresentation(UNDO_COPY, undoStatus(undo));
}

/** Redo's presentation: the same rules as Undo, read from the `redo_*` fields. */
export function redoPresentation(undo: UndoInfo | undefined): UndoPresentation {
  return stepPresentation(REDO_COPY, redoStatus(undo));
}

export function canActivateUndo(undo: UndoInfo | undefined): boolean {
  return undo?.state === "Ready";
}

export function canActivateRedo(undo: UndoInfo | undefined): boolean {
  return undo?.redo_state === "Ready";
}

const STEP_COMMANDS: Record<string, { copy: StepCopy; ready: (undo: UndoInfo) => boolean; present: (undo: UndoInfo) => UndoPresentation }> = {
  "file.undo": { copy: UNDO_COPY, ready: canActivateUndo, present: undoPresentation },
  "file.redo": { copy: REDO_COPY, ready: canActivateRedo, present: redoPresentation },
};

/**
 * The resolved command, including custom bindings, shares button readiness:
 * `file.undo` and `file.redo` run only when core reports their side Ready.
 */
export async function suppressUnavailableUndo(
  id: string,
  query: (query: Query) => Promise<QueryResult>,
  explain: (text: string) => void,
): Promise<boolean> {
  const step = STEP_COMMANDS[id];
  if (step === undefined) return false;
  try {
    const result = await query("Undo");
    if (!("Undo" in result)) throw new Error("Missing Undo status");
    if (step.ready(result.Undo)) return false;
    explain(step.present(result.Undo).explanation);
  } catch {
    explain(`${step.copy.verb} status is unavailable; try again`);
  }
  return true;
}
