import { expect, it } from "vitest";
import { isHotlistGoArgs } from "./hotlistArgs";
import { requiresHotlistPicker } from "./hotlist";
it.each(["toString", "__proto__", "constructor", "hasOwnProperty", "valueOf"])("5.2 rejects an unknown JSON property named %s despite Object.prototype inheritance", key => {
  const raw: unknown = JSON.parse(`{"${key}":{}}`);
  expect(Object.hasOwn(raw as object, key)).toBe(true);
  expect.soft(isHotlistGoArgs(raw)).toBe(false);
  expect.soft(requiresHotlistPicker("hotlist.go", raw)).toBe(false);
});
it("5.2 applies own-property validation to nested captured pane fields too", () => {
  const raw: unknown = JSON.parse('{"context":{"source":{"pane":"left","tab":3,"route_generation":7,"toString":1},"other":{"pane":"right","tab":9,"route_generation":2}}}');
  expect.soft(isHotlistGoArgs(raw)).toBe(false);
  expect.soft(requiresHotlistPicker("hotlist.go", raw)).toBe(false);
});
