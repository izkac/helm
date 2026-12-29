import { expect, it } from "vitest";
import type { CommandInfo } from "../generated/api";
import { pickerBindings, pickerBindingHint } from "./pickerHint";

it("uses null alone, preserves every full binding, and never infers legacy hints", () => {
  const bindings = ["Alt+A", "Alt+B", "Ctrl+D", "Meta+P"];
  const command: CommandInfo = { id: "hotlist.go", title: "Favorites", category: "Hotlist", args_schema: {}, bindings,
    binding_details: [
      { chord: bindings[0]!, args: { id: "fav" } },
      { chord: bindings[1]!, args: {} },
      { chord: bindings[2]!, args: null },
      { chord: bindings[3]!, args: { mode: "current" } },
    ] };
  expect(pickerBindings(command)).toEqual(["Ctrl+D"]);
  expect(pickerBindingHint([command])).toBe("Ctrl+D");
  expect(command.bindings).toEqual(bindings);
  expect(pickerBindings({ ...command, binding_details: undefined })).toEqual([]);
});
