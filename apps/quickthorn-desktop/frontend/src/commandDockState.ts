import { createEffect, createMemo, createSignal, on, onCleanup } from "solid-js";
import { CoreError } from "./coreError";
import type { Command, CmdlineCompletionWindow, CmdlineDockState, CmdlineHistoryWarning,
  CmdlineHistoryWindow, Query, QueryResult } from "./generated/api";

import { sameDockScope, type DockScope } from "./commandDockScope";
export type { DockScope } from "./commandDockScope";

const entryIds = new Set([
  "cmdline.focus", "cmdline.recall_previous", "cmdline.history_open",
  "cmdline.insert_name", "cmdline.insert_path", "cmdline.insert_dir",
]);

export const isDockEntry = (id: string) => entryIds.has(id);

export function historyWarning(warning?: CmdlineHistoryWarning | null): string | undefined {
  switch (warning) {
    case "malformed_store":
      return "Command history is unreadable. Check cmdline_history.json beside settings.toml. The next saved command starts a new history.";
    case "store_unavailable":
      return "Command history is available for this session. Check access to cmdline_history.json beside settings.toml, then reopen History to retry saving.";
  }
}

export const errorText = (error: unknown) => error instanceof Error ? error.message : String(error);

interface DockDependencies {
  scope: () => DockScope | undefined;
  visible: () => boolean;
  query: (query: Query) => Promise<QueryResult>;
  dispatch: (command: Command) => Promise<QueryResult | null>;
  dispatchInScope: (scope: DockScope, command: Command, current: () => boolean) => Promise<QueryResult | null>;
  openPalette: (query: string) => void;
  focusPane: () => void;
  refreshWorkspace: () => void;
  onRunStarted?: () => void;
}

export function createCommandDock(deps: DockDependencies) {
  const scope = createMemo(deps.scope, undefined, { equals: sameDockScope });
  const [drafts, setDrafts] = createSignal(new Map<number, string>());
  const [revealed, setRevealed] = createSignal(false);
  const visible = () => deps.visible() || revealed();
  const line = () => drafts().get(scope()?.tab ?? -1) ?? "";
  const [state, setState] = createSignal<CmdlineDockState>();
  const [previewLine, setPreviewLine] = createSignal<string>();
  const [stateRevision, refreshState] = createSignal(0);
  const [message, setMessage] = createSignal<string>();
  const [notice, setNotice] = createSignal<string>();
  const [armed, setArmed] = createSignal<{ terminal: boolean; message: string }>();
  const [submitting, setSubmitting] = createSignal(false);
  const [popover, setPopover] = createSignal<"history" | "completion">();
  const [history, setHistory] = createSignal<CmdlineHistoryWindow>();
  const [historyBusy, setHistoryBusy] = createSignal(false);
  const [completion, setCompletion] = createSignal<CmdlineCompletionWindow>();
  const [candidate, setCandidate] = createSignal(-1);
  let input: HTMLInputElement | undefined;
  let editEpoch = 0;
  let suggestionEpoch = 0;
  let focusEpoch = 0;
  let disposed = false;
  let walk: { entries: string[]; unfinished: string; index: number } | undefined;
  let completionBase: string | undefined;
  const dismissed = () => {
    suggestionEpoch++;
    setPopover(undefined);
    setCompletion(undefined);
    completionBase = undefined;
    setCandidate(-1);
  };

  onCleanup(() => { disposed = true; });
  createEffect(on(scope, () => {
    setState(undefined);
    setPreviewLine(undefined);
    setArmed(undefined);
    setMessage(undefined);
    setNotice(undefined);
    walk = undefined;
    dismissed();
  }));

  createEffect(() => {
    stateRevision();
    const captured = scope();
    const draft = line();
    if (!captured || !visible()) return;
    let valid = true;
    onCleanup(() => { valid = false; });
    void deps.query({ CmdlineDockState: { pane: captured.pane, line: draft } }).then(result => {
      if (!valid || !("CmdlineDockState" in result)) return;
      const next = result.CmdlineDockState;
      if (next.tab === captured.tab && next.folder_display === captured.folder) {
        setState(next);
        setPreviewLine(draft);
      }
    }).catch(error => {
      if (valid && !state()) setMessage(errorText(error));
    });
  });

  function focus() {
    setRevealed(true);
    input?.focus();
  }

  const hasFocus = () => input?.closest(".command-dock")?.contains(document.activeElement) ?? false;

  function blur() {
    focusEpoch++;
    setArmed(undefined);
    walk = undefined;
    dismissed();
    setRevealed(false);
  }

  function updateDraft(text: string, caret = text.length, keepSuggestions = false) {
    const captured = scope();
    if (!captured) return;
    editEpoch++;
    setArmed(undefined);
    setMessage(undefined);
    setNotice(undefined);
    if (!keepSuggestions) {
      walk = undefined;
      dismissed();
    }
    setDrafts(drafts => new Map(drafts).set(captured.tab, text));
    if (input) {
      // Moving the selection immediately also works for successive edits in one turn.
      if (input.value !== text) input.value = text;
      if (input.selectionStart !== caret) input.setSelectionRange(caret, caret);
    }
  }

  function edit(text: string, caret: number, composing: boolean) {
    const handoff = !composing && line() === "" && text.startsWith(">");
    updateDraft(handoff ? "" : text, caret);
    if (handoff) deps.openPalette(text.slice(1));
  }

  function handleEntry(id: string, inserted?: string) {
    if (!isDockEntry(id)) return false;
    focus();
    if (id === "cmdline.history_open") void openHistory();
    if (id === "cmdline.recall_previous") void walkHistory(-1);
    if (inserted !== undefined) {
      const current = line();
      const start = input?.selectionStart ?? current.length;
      const end = input?.selectionEnd ?? start;
      updateDraft(current.slice(0, start) + inserted + current.slice(end), start + inserted.length);
    }
    return true;
  }

  async function submit(terminal: boolean) {
    const captured = scope();
    const draft = line();
    if (!captured || !draft.trim() || submitting()) return;
    const edits = editEpoch;
    const focused = focusEpoch;
    const confirmed = armed()?.terminal === terminal;
    setArmed(undefined);
    setMessage(undefined);
    dismissed();
    setSubmitting(true);
    const current = () => !disposed && scope() === captured && edits === editEpoch && focused === focusEpoch;
    const args = { pane: captured.pane, line: draft, confirmed };
    try {
      const result = await deps.dispatchInScope(captured,
        terminal ? { CmdlineRunInTerminal: args } : { CmdlineSubmit: args }, current);
      if (!result) return;
      if ("CmdlineSubmitted" in result) {
        if (result.CmdlineSubmitted.kind === "navigated") deps.refreshWorkspace();
        if (result.CmdlineSubmitted.kind === "run_started") deps.onRunStarted?.();
      }
      // A receipt can clear the originating draft after focus moves, but never a newer edit.
      if (disposed || scope() !== captured || edits !== editEpoch) return;
      if ("CmdlineTerminal" in result && result.CmdlineTerminal === "opened_without_command") {
        setMessage("The terminal opened without the command. Paste the retained line there, or configure a supported terminal.");
        return;
      }
      if ("CmdlineSubmitted" in result && result.CmdlineSubmitted.kind === "palette_handoff") {
        if (!current()) return;
        deps.openPalette(result.CmdlineSubmitted.query);
      }
      updateDraft("");
    } catch (error) {
      if (!current()) return;
      if (error instanceof CoreError && typeof error.api.kind === "object" && "CmdlineConfirmationRequired" in error.api.kind) {
        setArmed({ terminal, message: error.api.reason });
      } else setMessage(errorText(error));
    } finally {
      if (!disposed) setSubmitting(false);
    }
  }

  async function readHistory(captured: DockScope) {
    const result = await deps.query({ CmdlineHistory: { pane: captured.pane, limit: 500 } });
    if (!("CmdlineHistory" in result)) throw new Error("Command history is unavailable.");
    return result.CmdlineHistory;
  }

  async function openHistory() {
    const captured = scope();
    if (!captured) return;
    dismissed();
    setMessage(undefined);
    setNotice(undefined);
    walk = undefined;
    const token = suggestionEpoch;
    setPopover("history");
    setHistory(undefined);
    try {
      const result = await readHistory(captured);
      if (!disposed && scope() === captured && suggestionEpoch === token) setHistory(result);
    } catch (error) {
      if (!disposed && scope() === captured && suggestionEpoch === token) setMessage(errorText(error));
    }
  }

  async function walkHistory(delta: -1 | 1) {
    if (popover() === "completion") dismissed();
    const captured = scope();
    if (!captured) return;
    if (!walk) {
      if (delta === 1) return;
      const token = ++suggestionEpoch;
      try {
        const result = history() && popover() === "history" ? history()! : await readHistory(captured);
        if (disposed || scope() !== captured || token !== suggestionEpoch) return;
        setHistory(result);
        walk = { entries: result.entries.map(entry => entry.line), unfinished: line(), index: -1 };
      } catch (error) {
        if (!disposed && scope() === captured && token === suggestionEpoch) setMessage(errorText(error));
        return;
      }
    }
    walk.index = Math.min(walk.entries.length - 1, Math.max(-1, walk.index - delta));
    updateDraft(walk.entries[walk.index] ?? walk.unfinished, undefined, true);
    setMessage(historyWarning(history()?.warning));
  }

  function chooseHistory(text: string) {
    focus();
    updateDraft(text);
  }

  async function forget(text: string) {
    const captured = scope();
    if (!captured || historyBusy()) return;
    const token = suggestionEpoch;
    setHistoryBusy(true);
    setMessage(undefined);
    setNotice(undefined);
    try {
      await deps.dispatch({ CmdlineHistoryForget: { line: text } });
      if (disposed || scope() !== captured || token !== suggestionEpoch) return;
      if (document.activeElement?.closest("[data-dock-forget]")) focus();
      const result = await readHistory(captured);
      if (!disposed && scope() === captured && token === suggestionEpoch) {
        setHistory(result);
        setNotice("History entry forgotten");
      }
    } catch (error) {
      if (!disposed && scope() === captured && token === suggestionEpoch) setMessage(errorText(error));
    } finally {
      if (!disposed) setHistoryBusy(false);
    }
  }

  function chooseCompletion(index: number, close = false) {
    const base = completionBase;
    const result = completion();
    const item = result?.candidates[index];
    if (base === undefined || !result || !item) return;
    const bytes = new TextEncoder().encode(base);
    const decoder = new TextDecoder();
    const prefix = decoder.decode(bytes.subarray(0, result.replace_start));
    const suffix = decoder.decode(bytes.subarray(result.replace_end));
    if (close) focus();
    updateDraft(prefix + item.text + suffix, prefix.length + item.text.length, !close);
    if (!close) setCandidate(index);
  }

  async function complete() {
    walk = undefined;
    const captured = scope();
    if (!captured) return;
    const count = completion()?.candidates.length ?? 0;
    if (popover() === "completion" && count > 0) {
      chooseCompletion((candidate() + 1) % count);
      return;
    }
    const token = ++suggestionEpoch;
    const draft = line();
    setNotice(undefined);
    setMessage(undefined);
    const caret = input?.selectionStart ?? draft.length;
    try {
      const result = await deps.query({
        CmdlineCompletion: { pane: captured.pane, line: draft, caret: new TextEncoder().encode(draft.slice(0, caret)).length },
      });
      if (disposed || scope() !== captured || token !== suggestionEpoch || document.activeElement !== input ||
          input?.selectionStart !== caret || !("CmdlineCompletion" in result)) return;
      if (result.CmdlineCompletion.candidates.length === 0) {
        setNotice("No completions");
        return;
      }
      completionBase = draft;
      setCompletion(result.CmdlineCompletion);
      setPopover("completion");
      chooseCompletion(0);
    } catch (error) {
      if (!disposed && scope() === captured && token === suggestionEpoch) setMessage(errorText(error));
    }
  }

  function escape() {
    if (popover()) dismissed();
    else {
      dismissed();
      deps.focusPane();
    }
  }

  return {
    scope, visible, line, state, mode: () => previewLine() === line() ? state()?.mode : undefined,
    setInput: (element: HTMLInputElement) => { input = element; },
    focus, hasFocus, blur, edit, handleEntry, submit, submitting, armed, message, setMessage, notice, setNotice, refreshState,
    entryGuard: () => {
      const target = scope();
      const epoch = editEpoch;
      const focused = focusEpoch;
      const active = document.activeElement;
      const start = input?.selectionStart;
      const end = input?.selectionEnd;
      return (expected?: DockScope) => !disposed &&
        (expected ? sameDockScope(scope(), expected) : scope() === target) &&
        editEpoch === epoch && focusEpoch === focused && document.activeElement === active &&
        (active !== input || (input?.selectionStart === start && input?.selectionEnd === end));
    },
    popover, dismissed, history, historyBusy, openHistory, chooseHistory, walkHistory, forget,
    completion, candidate, complete, chooseCompletion, escape,
  };
}

export type CommandDockState = ReturnType<typeof createCommandDock>;
