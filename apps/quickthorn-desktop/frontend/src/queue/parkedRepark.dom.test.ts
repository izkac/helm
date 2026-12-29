/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, JobInfo } from "../generated/api";
import { QueueConflictCard } from "./QueueConflictCard";
import { createQueueStore } from "./store";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; });

function parked(failure = false, generation = 7, target = "/dst/a", id = 3): JobInfo {
  return {
    id, generation, state: "AwaitingDecision", verb: "copy", failure_count: 0, skipped: 0, awaiting_resume: false,
    progress: { items_done: 0, items_total: 2, bytes_done: 0, bytes_total: 12 },
    ...(failure ? {
      parked_failure: { source: "/src/a", target, reason: `Read failed for ${target}`, origin: "Item" as const },
      decisions: { Failure: { retry: "Available" as const, skip: "Available" as const, skip_all: "Available" as const, abort: "Available" as const } },
    } : {
      parked_on: { source: "/src/a", target, existing_is_dir: false, existing_size: 5 },
      decisions: { Collision: { skip: "Available" as const, overwrite: "Available" as const, rename: "Available" as const, fail: "Available" as const, supplied_name: "Available" as const } },
    }),
  };
}

async function mount(initial: JobInfo[], dispatch: (command: Command) => Promise<null> = async () => null) {
  let listed = initial;
  const sent: Command[] = [];
  const queue = createQueueStore({ query: async () => ({ Jobs: listed }), dispatch: async (command) => { sent.push(command); return dispatch(command); } });
  await queue.refreshJobs();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(QueueConflictCard, {
    get job() { return queue.jobs().find((job) => job.id === queue.focusedConflictId()) ?? null; }, queue,
  }), host);
  return { host, sent, queue, poll: async (next: JobInfo[]) => { listed = next; await queue.refreshJobs(); } };
}

function click(host: HTMLElement, text: string) {
  const button = [...host.querySelectorAll("button")].find((button) => button.textContent === text || button.dataset.decision === text);
  expect(button, text).toBeDefined(); button!.click();
}

function name(host: HTMLElement, value: string) {
  click(host, "Use another name");
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Replacement name"]');
  expect(input).not.toBeNull(); input!.value = value; input!.dispatchEvent(new Event("input", { bubbles: true }));
  click(host, "Use name");
}

it("KF54 automatically presents a fast supplied-name repark and answers its displayed generation", async () => {
  const first = parked();
  const { host, queue, sent, poll } = await mount([first]);
  expect(host.textContent).toContain("“a”");
  name(host, "occupied");
  await vi.waitFor(() => expect(queue.focusedConflictId()).toBeNull());
  expect(host.querySelector(".conflict-card")).toBeNull();
  expect(sent).toEqual([{ ResolveConflictNamed: { job: first.id, name: "occupied", expected_generation: first.generation } }]);

  // A poll can still return the answered snapshot before seeing the next question.
  await poll([structuredClone(first)]);
  expect(queue.focusedConflictId()).toBeNull();
  const next = parked(false, 8, "/dst/occupied");
  await poll([next]); // No intermediate Running observation.
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(host.textContent).toContain("“occupied”");
  name(host, "fresh-name");
  expect(sent).toEqual([
    { ResolveConflictNamed: { job: first.id, name: "occupied", expected_generation: 7 } },
    { ResolveConflictNamed: { job: next.id, name: "fresh-name", expected_generation: 8 } },
  ]);
  await vi.waitFor(() => expect(queue.focusedConflictId()).toBeNull());
  await poll([structuredClone(next)]);
  expect(host.querySelector(".conflict-card")).toBeNull();
});

it("KF54 automatically presents the exact next failure when an accepted Retry reparks between polls", async () => {
  const first = parked(true);
  const { host, queue, sent, poll } = await mount([first]);
  click(host, "Retry");
  await vi.waitFor(() => expect(queue.focusedConflictId()).toBeNull());
  await poll([structuredClone(first)]);
  expect(host.querySelector(".conflict-card")).toBeNull();

  const next = parked(true, 8, "/dst/next-item");
  await poll([next]);
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(host.textContent).toContain(next.parked_failure!.reason);
  expect(host.textContent).toContain(next.parked_failure!.target);
  click(host, "Skip");
  expect(sent).toEqual([
    { ResolveFailure: { job: first.id, decision: "Retry", expected_generation: 7 } },
    { ResolveFailure: { job: next.id, decision: "Skip", expected_generation: 8 } },
  ]);
  await vi.waitFor(() => expect(queue.focusedConflictId()).toBeNull());
});

it.each([false, true])("KF54 dismissal survives identical polls without resolving, but belongs only to that question (failure=%s)", async (failure) => {
  const first = parked(failure);
  const { host, queue, sent, poll } = await mount([first]);
  host.querySelector<HTMLButtonElement>('button[aria-label="Dismiss conflict card"]')!.click();
  await poll([structuredClone(first)]);
  await poll([structuredClone(first)]);
  expect(queue.focusedConflictId()).toBeNull();
  expect(host.querySelector(".conflict-card")).toBeNull();
  expect(queue.jobs()).toEqual([first]);
  expect(queue.remainingParked()).toBe(1);
  expect(sent).toEqual([]);

  const next = parked(failure, 8, "/dst/new-question");
  await poll([next]);
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.textContent).toContain("new-question");
  expect(sent).toEqual([]);
});

it.each([false, true])("KF54 a new parked generation does not steal another card and remains reachable (failure=%s)", async (failure) => {
  const first = parked(failure);
  const other = parked(false, 11, "/dst/other", 9);
  const { host, queue, sent, poll } = await mount([first, other]);
  queue.dismissConflict();
  queue.reopenConflict(other.id);
  const next = parked(failure, 8, "/dst/new-question");
  await poll([next, structuredClone(other)]);
  expect(queue.focusedConflictId()).toBe(other.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(host.textContent).toContain("“other”");
  expect(host.textContent).not.toContain("new-question");
  expect(queue.remainingParked()).toBe(1);

  await poll([structuredClone(next), { ...other, state: "Completed", parked_on: null }]);
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(host.textContent).toContain("new-question");
  expect(sent).toEqual([]);
});

it.each(["removed", "terminal"])("KF54 clears parked observation and dismissal when a job is %s", async (exit) => {
  const first = parked();
  const { host, queue, sent, poll } = await mount([first]);
  queue.dismissConflict();
  await poll(exit === "removed" ? [] : [{ ...first, state: "Completed", parked_on: null }]);
  expect(queue.focusedConflictId()).toBeNull();
  expect(queue.remainingParked()).toBe(0);
  await poll([structuredClone(first)]);
  expect(queue.focusedConflictId()).toBe(first.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(sent).toEqual([]);
});

it.each([false, true])("KF54 a late accepted old answer cannot clear the newer focused question (failure=%s)", async (failure) => {
  let finish!: (value: null) => void;
  const first = parked(failure);
  const { host, queue, sent, poll } = await mount([first], () => new Promise((resolve) => { finish = resolve; }));
  if (failure) click(host, "Retry"); else name(host, "occupied");
  const next = parked(failure, 8, "/dst/new-question");
  await poll([next]);
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.textContent).toContain("new-question");
  finish(null);
  // The store and card both finish their asynchronous answer handlers.
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(queue.focusedConflictId()).toBe(next.id);
  expect(host.querySelectorAll(".conflict-card")).toHaveLength(1);
  expect(host.textContent).toContain("new-question");
  expect(sent).toHaveLength(1);
});
