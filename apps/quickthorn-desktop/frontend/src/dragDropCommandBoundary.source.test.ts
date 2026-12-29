import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const inventory = JSON.parse(
  readFileSync(new URL("./core-command-boundary.inventory.json", import.meta.url), "utf8"),
) as {
  gatewayCalls: Array<{ file: string; imported: string; local: string }>;
  bridgeImports: Array<{ file: string }>;
};
const explanation = readFileSync(new URL("./command-call-sites.md", import.meta.url), "utf8");

describe("drag-and-drop command boundary", () => {
  it("inventories the gateway-owned transfer route without another raw sender", () => {
    expect(inventory.gatewayCalls).toContainEqual(
      expect.objectContaining({ file: "main.tsx", imported: "transfer", local: "coreCommands.transfer" }),
    );
    expect(inventory.bridgeImports).toEqual([
      expect.objectContaining({ file: "coreCommandGateway.ts" }),
    ]);
    expect(explanation).toContain("In-app drag and drop");
    expect(explanation).toContain("`CoreCommandGateway.transfer` atomic");
  });
});
