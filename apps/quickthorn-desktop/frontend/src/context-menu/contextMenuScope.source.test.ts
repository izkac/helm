import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("../panel/FilePanel.tsx", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const menu = readFileSync(new URL("./ContextMenu.tsx", import.meta.url), "utf8");

describe("context menu gateway wiring", () => {
  it("prepares pointer and keyboard targets through core before opening", () => {
    expect(panel).toContain('invocation: "pointer"');
    expect(panel).toContain('invocation: "keyboard"');
    expect(shell).toContain('execute("select.context_prepare"');
    expect(shell).toContain("contextPrepareArgs");
    expect(shell).toContain("prepareScope");
  });

  it("validates captured scope before Copy and shows name/count on the menu", () => {
    expect(shell).toContain('execute("select.context_validate"');
    expect(shell).toContain("formatContextMenuScope");
    expect(menu).toContain("formatContextMenuScope");
    expect(menu).toContain("props.scope");
    expect(shell).toContain("parentOnly:");
  });
});
