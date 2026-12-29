import { expect, it, vi } from "vitest";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { openFolder } = await import("./hotlist");
const { openPair } = await import("./places");
const context = { source: { pane: "right" as const, tab: 17, route_generation: 3 }, other: { pane: "left" as const, tab: 2, route_generation: 8 } };
it.each(["folder", "pair"])("6.2 %s cancellation retires a late initial rejection as well as a late successful reply", async kind => {
  const abort = new AbortController(); let reject!: (error: unknown) => void; const cancelled: string[] = [];
  boundary.send.mockReset();
  boundary.send.mockImplementation(async (command: any) => {
    if (command.Execute.id === "folders.cancel") { cancelled.push(command.Execute.args.intent); return null; }
    return new Promise((_, refuse) => { reject = refuse; });
  });
  const pending = kind === "folder" ? openFolder({ intent: "owned", context, destination: { favorite_id: "date" } }, abort.signal)
    : openPair("pair", context, undefined, undefined, abort.signal, "owned");
  for (let n = 0; n < 10; n++) await Promise.resolve();
  abort.abort(); for (let n = 0; n < 10; n++) await Promise.resolve();
  const before = cancelled.length; reject(new Error("late initial failure")); await expect(pending).rejects.toBeDefined();
  expect(cancelled.length).toBeGreaterThan(before); expect(cancelled.every(intent => intent === "owned")).toBe(true);
});
