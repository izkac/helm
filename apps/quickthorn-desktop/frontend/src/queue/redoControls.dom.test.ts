/** @vitest-environment jsdom */
// multi-step-undo-and-redo 3.2: Redo sits beside Undo on both surfaces of the
// one global undo action — the activity band and the drawer footer. Both read
// the same `Query::Undo` answer: Redo activates only when core says Ready, and
// each control's tooltip lists the next steps with their depth.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { QueueSummary, UndoInfo, UndoStackEntry } from "../generated/api";
import { ActivityRow } from "./ActivityRow.tsx";
import { JobPanel } from "./JobPanel";
import { stackSummary } from "./undoStackSummary";

const summary: QueueSummary = {
  counts: { queued: 0, running: 0, paused: 0, awaiting_decision: 0, completed: 2, completed_with_errors: 0, failed: 0, cancelled: 0 },
  active_total: 0, history_total: 2, featured: [], unreviewed_issue_total: 0, order_generation: 1,
};
const undoStack: UndoStackEntry[] = [
  { source_job_id: 22, operation_label: "rename", available: true },
  { source_job_id: 21, operation_label: "copy", available: false, reason: "The copied file changed since" },
];
const redoStack: UndoStackEntry[] = [{ source_job_id: 24, operation_label: "move", available: true }];
const mixed = (redo_state: UndoInfo["state"], redo_disabled_reason: string | null = null): UndoInfo => ({
  state: "Ready", operation_label: "rename", undo_depth: 6, undo_stack: undoStack,
  redo_state, redo_disabled_reason, redo_operation_label: "move", redo_depth: redoStack.length, redo_stack: redoStack,
});

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });
const noop = () => undefined;

type Surface = "band" | "drawer";
function mount(surface: Surface, undo: UndoInfo | undefined, onRedo: () => void, onUndo: () => void = noop): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => surface === "band"
    ? ActivityRow({ queueSummary: summary, jobs: [], observation: noop, onNeedTransferDetail: noop, pendingActions: {},
      panelOpen: false, undo, onTogglePanel: noop, onUndo, onRedo, onJobAction: noop, onOpenDetails: noop })
    : JobPanel({ open: true, jobs: [], queueSummary: summary, activeWindow: undefined, historyWindow: undefined,
      remainingParked: 0, errorsFor: noop, observation: noop, onNeedTransferDetail: noop, pendingActions: {},
      onAction: noop, onLoadWindow: noop, onOpenDetails: noop, onClose: noop, undo, onUndo, onRedo }), host);
  return host;
}
const ids = { band: { undo: "global-undo", redo: "global-redo" }, drawer: { undo: "drawer-undo", redo: "drawer-redo" } };
const button = (host: HTMLElement, testId: string) => {
  const element = host.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
  expect(element, testId).not.toBeNull();
  return element!;
};
/** The text a screen reader announces as the control's description. */
const description = (control: HTMLElement) => (control.getAttribute("aria-describedby") ?? "").split(/\s+/)
  .map(id => document.getElementById(id)?.textContent ?? "").join(" ");

describe.each(["band", "drawer"] as const)("the %s surface", (surface) => {
  it("dispatches redo once per activation when core says Ready", () => {
    const onRedo = vi.fn(); const onUndo = vi.fn();
    const host = mount(surface, mixed("Ready"), onRedo, onUndo);
    const redo = button(host, ids[surface].redo);
    expect(redo.textContent).toContain("Redo");
    expect(redo.getAttribute("aria-disabled")).toBe("false");
    expect(redo.getAttribute("aria-label")).toBe("Redo Move (Ctrl+Y)");
    redo.click();
    expect(onRedo).toHaveBeenCalledTimes(1);
    expect(onUndo).not.toHaveBeenCalled();
  });

  it.each([["Busy", "Wait for the copy to finish"], ["Unavailable", "The moved file changed since the undo"], ["Empty", null]] as const)(
    "%s redo stays focusable, explains itself and dispatches nothing", (state, reason) => {
      const onRedo = vi.fn();
      const host = mount(surface, mixed(state, reason), onRedo);
      const redo = button(host, ids[surface].redo);
      redo.click();
      expect(onRedo).not.toHaveBeenCalled();
      expect(redo.hasAttribute("disabled")).toBe(false);
      expect(redo.getAttribute("aria-disabled")).toBe("true");
      expect(redo.getAttribute("aria-label")).toBe(reason ?? "Nothing to redo");
    });

  it("dispatches nothing before the first status arrives", () => {
    const onRedo = vi.fn();
    button(mount(surface, undefined, onRedo), ids[surface].redo).click();
    expect(onRedo).not.toHaveBeenCalled();
  });

  it("describes the next undo and redo steps, blocked ones with their reason, and the depth", () => {
    const info = mixed("Ready");
    const host = mount(surface, info, noop);
    for (const side of ["undo", "redo"] as const) {
      const control = button(host, ids[surface][side]);
      const text = description(control);
      const view = stackSummary(info, side);
      expect(view.depth).not.toBeNull();
      expect(text, `${side} depth`).toContain(view.depth!);
      for (const item of view.entries) expect(text, `${side} entry`).toContain(item.text);
      const tooltip = document.getElementById(control.getAttribute("aria-describedby")!.split(/\s+/)[0]!)!;
      expect(tooltip.getAttribute("role")).toBe("tooltip");
      const blocked = [...tooltip.querySelectorAll(".undo-stack-summary__entry--blocked")].map(node => node.textContent?.trim());
      expect(blocked, `${side} blocked entries`).toEqual(view.entries.filter(item => item.blocked).map(item => item.text));
    }
    expect(description(button(host, ids[surface].undo))).toContain("The copied file changed since");
  });
});

it("the shell wires both surfaces to the queue store's real redo", () => {
  const shell = readFileSync(resolve(__dirname, "../main.tsx"), "utf8");
  const panel = shell.slice(shell.indexOf("<JobPanel"), shell.indexOf("<ActivityRow"));
  const band = shell.slice(shell.indexOf("<ActivityRow"), shell.indexOf("<FunctionKeyBar"));
  for (const usage of [panel, band]) expect(usage).toMatch(/onRedo=\{\(\) => \{\s*void queue\.runRedo\(\)/);
});
