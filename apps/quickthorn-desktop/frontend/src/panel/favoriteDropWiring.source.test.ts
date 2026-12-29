import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
it("owns a real shared menu in the desktop shell, with both hover lanes and terminal cleanup", () => {
  expect(shell).toContain("new FavoriteDropMenuController(");
  expect(shell).toContain("<FavoriteDropMenu snapshot={favoriteDropSnapshot()} controller={favoriteDropMenu}");
  expect(shell).toMatch(/favoriteHover: \(event, target\) => favoriteDropMenu\.hover/);
  expect(shell).toMatch(/favoriteHover: hover => favoriteDropMenu\.hover/);
  expect(shell).toContain("return resolveDropTarget(");
  expect(shell).toMatch(/favoriteDrop: async \(event, target\)/);
  expect(shell).toContain("new FavoriteDropTransfers(");
  expect(shell).toContain("favoriteTransfers.nativeDrop(event, target)");
  expect(shell).toContain("favoriteTransfers.pointerDrop(hover)");
  expect(shell).toContain('invoke<number>("drag_claim", {id})');
});
