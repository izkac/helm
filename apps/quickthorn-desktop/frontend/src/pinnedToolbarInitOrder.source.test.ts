// Regression: the 12-14 release crashed on startup with "Cannot access
// 'fnBarCommands' before initialization". createMemo runs at once, so the
// pinned-toolbar memo must be declared after the resource it reads.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const shell = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");

it("declares the pinned-toolbar memo after fnBarCommands", () => {
  const resource = shell.indexOf("const [fnBarCommands");
  const memo = shell.indexOf("const pinnedToolbar = createMemo(");
  expect(resource).toBeGreaterThan(-1);
  expect(memo).toBeGreaterThan(resource);
});
