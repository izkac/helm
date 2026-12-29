/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { Command, JobInfo } from "../generated/api";
import { QueueConflictCard } from "./QueueConflictCard";
import { createQueueStore } from "./store";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; });
export function collision(generation = 7): JobInfo {
  return {
    id: 3, generation, state: "AwaitingDecision", verb: "copy", failure_count: 0, skipped: 0, awaiting_resume: false,
    progress: { items_done: 0, items_total: 2, bytes_done: 0, bytes_total: 12 },
    parked_on: { source: "/src/a", target: "/dst/a", existing_is_dir: false, existing_size: 5 },
    decisions: { Collision: { skip: "Available", overwrite: "Available", rename: "Available", fail: "Available", supplied_name: "Available" } },
  };
}
async function mount(dispatch: (command: Command) => Promise<null> = async () => null) {
  let listed = collision();
  const sent: Command[] = [];
  const queue = createQueueStore({ query: async () => ({ Jobs: [listed] }), dispatch: async (c) => { sent.push(c); return dispatch(c); } });
  await queue.refreshJobs();
  const [shown, setShown] = createSignal(listed);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => QueueConflictCard({ get job() { return shown(); }, queue }), host);
  return { host, sent, queue, setShown, poll: async (next: JobInfo) => { listed = next; await queue.refreshJobs(); setShown(next); } };
}
function click(host: HTMLElement, text: string) {
  const button = [...host.querySelectorAll("button")].find((b) => b.textContent === text);
  expect(button, text).toBeDefined(); button!.click();
}
function type(host: HTMLElement, value: string) {
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Replacement name"]');
  expect(input).not.toBeNull(); input!.value = value; input!.dispatchEvent(new Event("input", { bubbles: true })); return input!;
}
it("6.2 sends one raw named answer with the displayed generation and no apply-to-all", async () => {
  let finish!: (value: null) => void;
  const { host, sent } = await mount(() => new Promise((resolve) => { finish = resolve; }));
  host.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
  click(host, "Use another name");
  expect(host.querySelector('input[type="checkbox"]')).toBeNull();
  const input = type(host, "  raw name  ");
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, isComposing: true }));
  expect(sent).toEqual([]);
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  click(host, "Use name");
  expect(sent).toEqual([{ ResolveConflictNamed: { job: collision().id, name: "  raw name  ", expected_generation: collision().generation } }]);
  finish(null);
});
it("6.2 preserves drafts on polling, resets new questions and keeps late refusal out of the new form", async () => {
  let refuse!: (reason: Error) => void;
  const { host, sent, poll } = await mount(() => new Promise((_resolve, reject) => { refuse = reject; }));
  click(host, "Use another name");
  const input = type(host, "occupied");
  await poll(structuredClone(collision()));
  expect(host.querySelector('input[aria-label="Replacement name"]')).toBe(input);
  expect(input.value).toBe("occupied");
  click(host, "Use name");
  const next = { ...collision(collision().generation + 1), parked_on: { ...collision().parked_on!, target: "/dst/occupied" } };
  await poll(next);
  expect(host.querySelector('input[aria-label="Replacement name"]')).toBeNull();
  expect(host.querySelector<HTMLInputElement>('input[type="checkbox"]')!.checked).toBe(false);
  click(host, "Use another name"); type(host, "new question draft");
  refuse(new Error("Stale observation"));
  await new Promise((resolve) => setTimeout(resolve, 0));
  await vi.waitFor(() => expect(host.textContent).not.toContain("Stale observation"));
  expect(host.querySelector<HTMLInputElement>('input[aria-label="Replacement name"]')!.value).toBe("new question draft");
  expect(sent).toHaveLength(1);
});
it("6.2 shows a refusal on its original observation without automatically retrying", async () => {
  const { host, sent, poll } = await mount(async () => { throw new Error("Invalid destination name"); });
  click(host, "Use another name"); type(host, ""); click(host, "Use name"); expect(sent).toEqual([]);
  type(host, "bad/name"); click(host, "Use name");
  await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain("Invalid destination name"));
  await poll(structuredClone(collision()));
  expect(host.querySelector<HTMLInputElement>('input[aria-label="Replacement name"]')!.value).toBe("bad/name");
  expect(sent).toHaveLength(1);
});
it("6.2 an old accepted answer cannot dismiss the same job's newer question", async () => {
  let finish!: (value: null) => void;
  const { host, queue, poll } = await mount(() => new Promise((resolve) => { finish = resolve; }));
  click(host, "Use another name"); type(host, "occupied"); click(host, "Use name");
  await poll({ ...collision(collision().generation + 1), parked_on: { ...collision().parked_on!, target: "/dst/occupied" } });
  finish(null); await Promise.resolve(); await Promise.resolve(); await Promise.resolve();
  expect(queue.focusedConflictId()).toBe(collision().id);
});
it("6.2 keeps unavailable names and ordinary actions absent with their reasons readable", async () => {
  const { host, poll } = await mount();
  await poll({ ...collision(), decisions: { Collision: { skip: "Available", fail: "Available",
    rename: { Unavailable: { reason: "Children depend on this directory" } }, overwrite: { Unavailable: { reason: "A directory cannot be replaced" } },
    supplied_name: { Unavailable: { reason: "An internal staging destination cannot be renamed" } } } } });
  expect(host.querySelector('[data-decision="Rename"]')).toBeNull(); expect(host.querySelector('[data-decision="Overwrite"]')).toBeNull();
  expect([...host.querySelectorAll("button")].find((b) => b.textContent === "Use another name")).toBeUndefined();
  expect(host.textContent).toContain("Children depend on this directory");
  expect(host.textContent).toContain("An internal staging destination cannot be renamed");
});
