import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
it("does not reopen the picker after a targeted hotlist.go has executed", () => {
  const source = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
  const handler = source.slice(source.indexOf("  function handleExecutedCommand("), source.indexOf("  const routeShellActivation"));
  expect(handler).toContain('if (id !== "hotlist.go") return openShellOverlayFor(id, pane)');
});
