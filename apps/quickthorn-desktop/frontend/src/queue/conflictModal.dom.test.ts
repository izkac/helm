/** @vitest-environment jsdom */
/**
 * UX-05 / UX-25 (2026-11-20 desktop audit). While a conflict question is on
 * screen, workspace chords (Tab, F8, Shift+Delete, F5…) fired behind it — F8
 * stacked "Delete to Trash?" over the open question. The card also repeated
 * the full path three times and did not say which side was newer or larger.
 */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import type { JobInfo } from "../generated/api";
import { shouldSuppressChords, type OverlayChordState } from "../overlays/suppress";
import { ConflictCard } from "./ConflictCard";
import { conflictQuestionOpen } from "./conflict";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); dispose = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });

const parked: JobInfo = {
  id: 4, generation: 9, verb: "copy", state: "AwaitingDecision", failure_count: 0, skipped: 0,
  awaiting_resume: false,
  progress: { bytes_done: 0, bytes_total: 10, items_done: 0, items_total: 1 },
  parked_on: {
    source: "/C/src/report.txt", target: "/D/out/report.txt", existing_is_dir: false, existing_size: 4,
    incoming: { kind: "File", size: 10, modified: 2_000 },
    existing: { kind: "File", size: 4, modified: 1_000 },
  },
};

const closed: OverlayChordState = {
  introOpen: false, namePromptOpen: false, paletteOpen: false, helpOpen: false, hotlistOpen: false,
  historyOpen: false, locationsOpen: false, settingsOpen: false, confirmDeleteOpen: false,
  viewerOpen: false, findOpen: false, multiRenameOpen: false, connectionsOpen: false, contextMenuOpen: false,
};

function mount() {
  const pane = document.createElement("div");
  pane.tabIndex = 0;
  pane.dataset.testid = "pane-left-rows";
  document.body.append(pane);
  const host = document.createElement("div");
  document.body.append(host);
  const onResolve = vi.fn();
  const onDismiss = vi.fn();
  dispose = render(() => createComponent(ConflictCard, { job: parked, onResolve, onDismiss }), host);
  return { pane, host, onResolve, onDismiss };
}

const flush = async () => { for (let i = 0; i < 4; i++) await Promise.resolve(); };

it("gates workspace chords while a conflict question is open", () => {
  expect(conflictQuestionOpen(parked)).toBe(true);
  expect(conflictQuestionOpen({ ...parked, state: "Running", parked_on: null })).toBe(false);
  expect(shouldSuppressChords({ ...closed, conflictOpen: true })).toBe(true);
  expect(shouldSuppressChords(closed)).toBe(false);
  const main = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../main.tsx"), "utf8");
  expect(main).toContain("conflictOpen: conflictQuestionOpen(focusedConflictJob()),");
});

it("keeps keys pressed on a pane inside the card: F8 never reaches the workspace, S answers", async () => {
  const { pane, host, onResolve } = mount();
  await flush();
  pane.focus();
  const workspace = vi.fn();
  window.addEventListener("keydown", workspace);
  pane.dispatchEvent(new KeyboardEvent("keydown", { key: "F8", bubbles: true, cancelable: true }));
  expect(workspace).not.toHaveBeenCalled();
  expect(host.querySelector(".conflict-card")!.contains(document.activeElement)).toBe(true);
  pane.focus();
  pane.dispatchEvent(new KeyboardEvent("keydown", { key: "s", bubbles: true, cancelable: true }));
  await flush();
  expect(onResolve).toHaveBeenCalledWith("Skip", false, parked);
  expect(workspace).not.toHaveBeenCalled();
  window.removeEventListener("keydown", workspace);
});

it("UX-05: Enter from the pane skips the displayed conflict exactly once", async () => {
  const { pane, onResolve } = mount();
  await flush();
  pane.focus();
  const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
  pane.dispatchEvent(enter);
  await flush();
  expect(onResolve).toHaveBeenCalledTimes(1);
  expect(onResolve).toHaveBeenCalledWith("Skip", false, parked);
  expect(enter.defaultPrevented).toBe(true);
});

it("names the item once and marks the newer and the larger side", async () => {
  const { host } = mount();
  await flush();
  const text = host.textContent ?? "";
  expect(text).toContain("“report.txt” already exists in /D/out");
  expect(text).not.toContain("/C/src/report.txt");
  expect(text).not.toContain("/D/out/report.txt");
  const incoming = host.querySelector('[aria-label="Incoming item"]')!;
  const existing = host.querySelector('[aria-label="Existing destination"]')!;
  expect(incoming.querySelector('[data-mark="newer"]')).not.toBeNull();
  expect(incoming.querySelector('[data-mark="larger"]')).not.toBeNull();
  expect(existing.querySelector("[data-mark]")).toBeNull();
});
