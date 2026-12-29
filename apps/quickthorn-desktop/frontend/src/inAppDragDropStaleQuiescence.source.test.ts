import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const source = readFileSync(
  new URL("../e2e/in-app-drag-drop.spec.ts", import.meta.url),
  "utf8",
);

it("orders stale no-effect assertions after a visible gateway action and checks job identity", () => {
  expect(source).toContain("staleJobIdsBefore");
  expect(source).toContain("staleJobIdsAfter");
  expect(source).toContain("staleBarrierRow");
  expect(source).toContain('.pane[data-side="left"][data-active="true"]');
  expect(source).toContain("toHaveClass(/row--cursor/");
  expect(source).toContain("expect(staleJobIdsAfter).toEqual(staleJobIdsBefore)");
  expect(source.indexOf("expect(staleJobIdsAfter).toEqual(staleJobIdsBefore)")).toBeLessThan(
    source.lastIndexOf("expect(await snapshot()).toEqual(beforeStale)"),
  );
});
