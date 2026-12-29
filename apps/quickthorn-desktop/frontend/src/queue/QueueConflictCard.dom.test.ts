/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { batch, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { Command, ConflictDecision, JobInfo, Query, QueryResult } from "../generated/api";
import { QueueConflictCard } from "./QueueConflictCard";
import { createQueueStore } from "./store";

function parked(id: number, generation: number, name: string): JobInfo {
  return {
    id, generation, verb: "copy", state: "AwaitingDecision",
    progress: { items_done: 0, items_total: 2, bytes_done: 0, bytes_total: 20 },
    failure_count: 0, skipped: 0, awaiting_resume: false,
    parked_on: { source: `/src/${name}`, target: `/dst/${name}`, existing_is_dir: false, existing_size: 10 },
  };
}

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; });

async function fixture(controlledObservation = true) {
  const displayed = parked(7, 31, "displayed.txt");
  const other = parked(19, 82, "other.txt");
  const latest = { ...displayed, generation: displayed.generation + 1,
    parked_on: { ...displayed.parked_on!, target: "/dst/next.txt" } };
  let listed = [displayed, other];
  const sent: Command[] = [];
  const queue = createQueueStore({
    query: async (q: Query): Promise<QueryResult> => {
      if (q === "Jobs") return { Jobs: listed };
      throw new Error(`unexpected query ${JSON.stringify(q)}`);
    },
    dispatch: async (command) => { sent.push(command); return null; },
  });
  await queue.refreshJobs();
  const [shown, setShown] = createSignal<JobInfo | null>(displayed);
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => QueueConflictCard({
    get job() {
      return controlledObservation ? shown()
        : queue.jobs().find((job) => job.id === queue.focusedConflictId()) ?? null;
    },
    queue,
  }), host);
  // Keep the rendered observation while the real store sees a newer park and
  // another focused job. Reading either at click time would misaddress it.
  if (controlledObservation) {
    listed = [latest, other];
    await queue.refreshJobs();
    queue.reopenConflict(other.id);
    expect(queue.focusedConflictId()).toBe(other.id);
    expect(queue.jobs().find((job) => job.id === displayed.id)?.generation).toBe(latest.generation);
  }
  expect(host.querySelector("[role=dialog]")?.getAttribute("data-job-id")).toBe(String(displayed.id));
  // The card names the item once, not its full path (UX-25).
  expect(host.textContent).toContain("“displayed.txt”");
  expect(host.textContent).not.toContain("next.txt");
  return { displayed, other, latest, queue, sent, host, setShown };
}

describe("KF18 desktop rendered conflict ownership", () => {
  it.each(["Skip", "Overwrite", "Rename", "Fail"] as const)(
    "dispatches the controlled rendered observation after a real %s click and apply-to-all change",
    async (decision: ConflictDecision) => {
      const { displayed, other, queue, sent, host } = await fixture();
      const apply = host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
      expect(apply.checked).toBe(false);
      apply.click();
      expect(apply.checked).toBe(true);
      host.querySelector<HTMLButtonElement>(`button[data-decision="${decision}"]`)!.click();
      await Promise.resolve();
      expect(sent).toEqual([{ ResolveConflict: {
        job: displayed.id, expected_generation: displayed.generation,
        decision, apply_to_all: true,
      } }]);
      expect(queue.focusedConflictId()).toBe(other.id);
    },
  );

  it("keeps a connected rendered click owned during focus change, then uses the newly rendered job", async () => {
    const { displayed, other, queue, sent, host } = await fixture(false);
    const oldChoice = host.querySelector<HTMLButtonElement>('button[data-decision="Overwrite"]')!;
    batch(() => {
      queue.reopenConflict(other.id);
      expect(queue.focusedConflictId()).toBe(other.id);
      expect(oldChoice.isConnected).toBe(true);
      oldChoice.click();
    });
    await Promise.resolve();
    expect(sent).toEqual([{ ResolveConflict: {
      job: displayed.id, expected_generation: displayed.generation,
      decision: "Overwrite", apply_to_all: false,
    } }]);
    expect(queue.focusedConflictId()).toBe(other.id);
    expect(host.querySelector("[role=dialog]")?.getAttribute("data-job-id")).toBe(String(other.id));
    expect(host.textContent).toContain("“other.txt”");
    host.querySelector<HTMLButtonElement>('button[data-decision="Skip"]')!.click();
    await Promise.resolve();
    expect(sent).toEqual([
      { ResolveConflict: { job: displayed.id, expected_generation: displayed.generation, decision: "Overwrite", apply_to_all: false } },
      { ResolveConflict: { job: other.id, expected_generation: other.generation, decision: "Skip", apply_to_all: false } },
    ]);
    await vi.waitFor(() => expect(queue.focusedConflictId()).toBeNull());
    expect(host.querySelectorAll("button, input")).toHaveLength(0);
  });

  it("dismisses through the production callback without resolving or cancelling", async () => {
    const { queue, sent, host } = await fixture(false);
    host.querySelector<HTMLButtonElement>('button[aria-label="Dismiss conflict card"]')!.click();
    expect(queue.focusedConflictId()).toBeNull();
    expect(sent).toEqual([]);
  });

  it("renders no controls for absent observations and dispatches each newly shown observation", async () => {
    const { latest, other, sent, host, setShown } = await fixture();
    setShown(null);
    expect(host.querySelector("[role=dialog]")).toBeNull();
    expect(host.querySelectorAll("button, input")).toHaveLength(0);
    expect(sent).toEqual([]);
    for (const shown of [latest, other]) {
      setShown(shown);
      expect(host.querySelector("[role=dialog]")?.getAttribute("data-job-id")).toBe(String(shown.id));
      expect(host.textContent).toContain(`“${shown.parked_on!.target.split("/").pop()}”`);
      host.querySelector<HTMLButtonElement>('button[data-decision="Rename"]')!.click();
      await Promise.resolve();
      expect(sent.at(-1)).toEqual({ ResolveConflict: {
        job: shown.id, expected_generation: shown.generation,
        decision: "Rename", apply_to_all: false,
      } });
    }
    expect(sent).toHaveLength(2);
  });
});
