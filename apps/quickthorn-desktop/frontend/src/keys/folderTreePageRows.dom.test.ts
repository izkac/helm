/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";

const query = vi.fn();
const execute = vi.fn();
vi.mock("../api", () => ({ query: (...args: unknown[]) => query(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => execute(...args) }));

const { ChordResolver } = await import("./resolver");

afterEach(() => {
  document.body.replaceChildren();
  vi.clearAllMocks();
});

it("dispatches both tree page movements with the focused tree's measured rows", async () => {
  document.body.innerHTML = '<div data-tree-page-rows="5"></div><div data-tree-focused data-tree-page-rows="12"></div>';
  const resolver = new ChordResolver({ pageRows: () => 99 });
  for (const [key, move, binding] of [["PageUp", "page_up", "PgUp"], ["PageDown", "page_down", "PgDn"]] as const) {
    query.mockResolvedValueOnce({ ChordResolution: { Command: { id: "tree.cursor", args: { move } } } });
    expect(await resolver.feed({ key, ctrlKey: false, altKey: false, shiftKey: false })).toMatchObject({ kind: "executed" });
    expect(execute).toHaveBeenLastCalledWith("tree.cursor", { move, rows: 12 }, binding);
  }
});
