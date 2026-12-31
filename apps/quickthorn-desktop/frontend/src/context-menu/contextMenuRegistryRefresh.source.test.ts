import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const settings = readFileSync(new URL("../overlays/SettingsOverlay.tsx", import.meta.url), "utf8");
const section = readFileSync(new URL("../overlays/KeymapSection.tsx", import.meta.url), "utf8");
const keymap = readFileSync(new URL("../overlays/keymap.ts", import.meta.url), "utf8");

describe("shared command registry refresh", () => {
  it("refetches the one shared registry after successful keymap mutations", () => {
    expect(shell).toContain("refetch: refetchCommands");
    expect(shell).toContain("onCommandRegistryChange={() => void refetchCommands()}");
    expect(settings).toContain("onCommandRegistryChange: () => void");
    // Multi-line now that the section also takes the Help handoff target and
    // the footer's write tracker (workspace-keyboard-help-redesign).
    expect(settings).toContain("<KeymapSection");
    expect(settings).toContain("onRegistryChange={props.onCommandRegistryChange}");
    expect(section).toContain("onRegistryChange: () => void");
    expect(section).toContain("onRegistryChange: props.onRegistryChange");
    expect(keymap).toContain("onRegistryChange?: () => void");
    expect(keymap.match(/callbacks\.onRegistryChange\?\.\(\)/g)?.length).toBeGreaterThanOrEqual(5);
    // The palette's list leaves out commands that need arguments, such as Sort By.
    expect(shell).toContain("createResource(() => loadAllCommands())");
    expect(shell).toContain("commands={fnBarCommands() ?? []}");
    expect(shell).toContain("projectContextMenu(fnBarCommands() ?? [])");
  });

  it("does not query the registry while opening the context menu", () => {
    const openRoute = shell.slice(
      shell.indexOf("async function openContextMenu"),
      shell.indexOf("createEffect", shell.indexOf("async function openContextMenu")),
    );
    expect(openRoute).not.toMatch(/loadAllCommands|loadPaletteCommands|loadKeymapCommands|query\(/);
  });
});
