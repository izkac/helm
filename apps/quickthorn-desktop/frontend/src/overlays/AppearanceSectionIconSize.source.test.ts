import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const section = readFileSync(new URL("./AppearanceSection.tsx", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("the Config UI's icon-size control", () => {
  it("stands beside the density control, driven by its own controller", () => {
    expect(section).toContain("IconSizeListController");
    expect(section).toContain("loadIconSize");
    expect(section).toContain("ICON_SIZE_OPTIONS");
    expect(section).toContain("iconSizeController.initialize(current)");
    expect(section).toContain("iconSizeController.select(index())");
    // Beside density, not instead of it: both lists stay in the section.
    expect(section).toContain('aria-label="Density"');
  });

  it("names what it changes, and is reachable and operable by keyboard", () => {
    expect(section).toContain('aria-label="Icon size"');
    expect(section).toMatch(/data-testid="appearance-icon-size-list"[\s\S]{0,200}tabIndex=\{0\}/);
    expect(section).toContain("onIconSizeListKeyDown");
    expect(section).toContain("listKeyDownFor(iconSizeController)");
    expect(section).toContain("aria-activedescendant={`appearance-icon-size-option-");
  });

  it("shows a refused write as refused, on its own error line", () => {
    expect(section).toContain("setIconSizeError");
    expect(section).toMatch(/Show when=\{iconSizeError\(\)\}/);
  });

  it("applies the stored size at boot, so the panes open at it without a restart", () => {
    expect(main).toContain("applyIconSize");
    expect(main).toContain('result.Settings.ui.icon_size ?? "medium"');
  });
});
