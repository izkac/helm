import { expect, it, vi } from "vitest";
import type { CommandInfo, Query } from "../generated/api";
const read = vi.hoisted(() => vi.fn());
vi.mock("../api", () => ({ query: read }));
vi.mock("../coreCommandGateway", () => ({ dispatch: vi.fn() }));
const { KeymapEditorController } = await import("./keymap");
it("5.6 label search projects the already observed registry and preserves the single core fuzzy query", async () => {
  const command: CommandInfo = { id: "hotlist.go", title: "Go", category: "Hotlist", args_schema: {}, bindings: ["Ctrl+H"],
    binding_details: [{ chord: "Ctrl+H", args: { id: "a" }, target: { kind: "favorite", id: "a", name: "Archive" } }] };
  read.mockImplementation(async (q: Query) => ({ Commands: typeof q !== "string" && "Commands" in q && q.Commands.query ? [] : [command] }));
  const noop = () => {};
  const controller = new KeymapEditorController({ onCommandsChange: noop, onHighlightChange: noop, onArmedChange: noop, onResetAllArmedChange: noop, onRebound: noop,
    onPresetHighlightChange: noop, onPresetApplied: noop, onError: noop });
  await controller.setQuery(""); read.mockClear(); await controller.setQuery("Archive");
  expect(controller.commands()).toEqual([command]);
  expect(read.mock.calls.map(([q]) => q)).toEqual([{ Commands: { query: "Archive" } }]);
});
