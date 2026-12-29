/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { createComponent } from "solid-js";
import type { JobInfo } from "../generated/api";
import { ConflictCard } from "./ConflictCard";
import { TransferDetails } from "./TransferDetails.tsx";

let dispose: (() => void) | undefined;
const sourcePayload = "source alpha";
const destinationPayload = "existing distinct payload";
const sourceModified = -1;
const destinationModified = 86_401;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; vi.restoreAllMocks(); });
function job(known = true): JobInfo {
  return {
    id: 9, generation: 42, verb: "copy", state: "AwaitingDecision", failure_count: 0,
    skipped: 0, awaiting_resume: false,
    progress: { bytes_done: 0, bytes_total: 35, items_done: 0, items_total: 1 },
    parked_on: Object.assign({ source: "/source/report", target: "/out/report", existing_is_dir: false, existing_size: destinationPayload.length },
      known ? { incoming: { kind: "File" as const, size: sourcePayload.length, modified: sourceModified }, existing: { kind: "File" as const, size: destinationPayload.length, modified: destinationModified } }
        : { incoming: null, existing: null }),
  };
}
function mount(surface: "card" | "details", known: boolean) {
  const host = document.createElement("div"); document.body.append(host);
  const shown = job(known);
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  dispose = render(() => surface === "card"
    ? createComponent(ConflictCard, { job: shown, onDismiss: () => {}, onResolve: () => {} })
    : createComponent(TransferDetails, { job: shown, observation: undefined, onClose: () => {}, onAction: () => {},
        onLoadFileOutcomes: () => {}, onNeedJobErrors: () => {}, onAcknowledgeIssues: () => {} }), host);
  return host;
}
it.each(["card", "details"] as const)("%s renders both captured sides including signed times", (surface) => {
  const host = mount(surface, true);
  const incoming = host.querySelector('[aria-label="Incoming item"]');
  const existing = host.querySelector('[aria-label="Existing destination"]');
  expect(incoming?.textContent ?? "").toContain(`${sourcePayload.length} B`);
  expect(existing?.textContent ?? "").toContain(`${destinationPayload.length} B`);
  expect(incoming?.querySelector("time")?.getAttribute("datetime")).toBe(new Date(sourceModified * 1000).toISOString());
  expect(existing?.querySelector("time")?.getAttribute("datetime")).toBe(new Date(destinationModified * 1000).toISOString());
  // Details shows both full paths; the card names the item once (UX-25).
  if (surface === "details") {
    expect(host.textContent).toContain("/source/report");
    expect(host.textContent).toContain("/out/report");
  } else {
    expect(host.textContent).toContain("“report” already exists in /out");
    expect(host.textContent).toContain("From /source");
  }
});
it.each(["card", "details"] as const)("%s states unavailable for absent facts", (surface) => {
  const host = mount(surface, false);
  for (const side of ["Incoming item", "Existing destination"]) {
    const text = host.querySelector(`[aria-label="${side}"]`)?.textContent ?? "";
    expect(text.match(/Unavailable/g)?.length ?? 0).toBeGreaterThanOrEqual(2);
    expect(text).not.toContain("0 B");
  }
  expect(host.querySelectorAll("time")).toHaveLength(0);
});
it.each(["Queued", "Running"] as const)("%s without an observed question is not a collision", (state) => {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(ConflictCard, { job: { ...job(), state, parked_on: null }, onDismiss: () => {}, onResolve: () => {} }), host);
  expect(host.querySelector('[role="dialog"]')).toBeNull();
});
