import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
it("5.6 all actual manager entrances refresh the shell command resource after shortcut writes", () => {
  for (const file of ["HotlistOverlay.tsx", "FavoritesQuickMenu.tsx", "DroppedFavoriteOverlay.tsx"]) {
    const source = readFileSync(new URL(file, import.meta.url), "utf8");
    expect(source, file).toContain("onRegistryChange={props.onRegistryChange}");
  }
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
  for (const name of ["HotlistOverlay", "FavoritesQuickMenu", "DroppedFavoriteOverlay"]) {
    const component = main.slice(main.indexOf(`<${name}`)).split("/>")[0]!;
    expect(component, name).toContain("onRegistryChange={() => void refetchCommands()}");
  }
});
