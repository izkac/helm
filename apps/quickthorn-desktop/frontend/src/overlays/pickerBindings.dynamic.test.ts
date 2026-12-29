import { expect, it } from "vitest";
import { PickerTransferKeys } from "./pickerBindings";
import type { FolderPickerBindings } from "../generated/api";
const keys: FolderPickerBindings = { open: "Enter", other: "Alt+Enter", new_tab: "Ctrl+Enter", quick_key_modifier: "Alt", copy_here: "F5", move_here: "F6", show_target: "Ctrl+K, T" };
const event = (key: string, ctrlKey = false) => ({ key, ctrlKey, altKey: false, shiftKey: false });
it("6.2 effective Show target consumes prefixes and resets on rebind or unbind without taking F3", () => {
  const matcher = new PickerTransferKeys();
  expect(matcher.feed(event("k", true), keys)).toEqual({ consumed: true });
  expect(matcher.feed(event("t"), keys)).toEqual({ consumed: true, showTarget: true });
  matcher.feed(event("k", true), keys);
  expect(matcher.feed(event("t"), { ...keys, show_target: null }).consumed).toBe(false);
  expect(matcher.feed(event("F3"), keys).consumed).toBe(false);
  expect(matcher.feed(event("F9"), { ...keys, show_target: "F9" })).toEqual({ consumed: true, showTarget: true });
  expect(matcher.feed(event("F5"), { ...keys, copy_here: null }).consumed).toBe(true);
});
