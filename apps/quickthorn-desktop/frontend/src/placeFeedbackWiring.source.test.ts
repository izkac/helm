import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";

const main = readFileSync(fileURLToPath(new URL("./main.tsx", import.meta.url)), "utf8");

it("the shell shows place outcomes from chords, the palette and the picker, with Undo open", () => {
  // A bound chord and a palette pick both end in the same store the picker publishes to.
  expect(main).toContain("onPlaceResult: result => { void placeFeedback.fromResult(result); }");
  expect(main).toMatch(/execute: async \(id, args\) => \{ const result = await execute\(id, args\); void placeFeedback\.fromResult\(result\);/);
  expect(main).toMatch(/<PlaceFeedback onUndone=\{/);
});
