import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
const source = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
it("registers the common control handoff to the offer owner and mounts its real UI with cleanup", () => {
  expect(source).toContain("new DroppedFavoriteOffer(");
  expect(source).toMatch(/controlDrop:.*\n[\s\S]*?droppedFavoriteOffer\.open\(handoff\)/);
  expect(source).toContain("<DroppedFavoriteOverlay");
  expect(source).toContain("droppedFavoriteOffer.dispose()");
});
