import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const toolbar = readFileSync(new URL("./Toolbar.tsx", import.meta.url), "utf8");
const popover = readFileSync(new URL("./SettingsPopover.tsx", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("Settings popover wiring", () => {
  it("is a labelled nonmodal popover, not a menu of mixed form controls", () => {
    const trigger = toolbar.match(/<button\b[^>]*data-testid=\{TOOLBAR_MENU_TEST_ID\}[\s\S]*?<\/button>/)?.[0];
    expect(trigger).toBeDefined();
    expect(trigger).toContain('aria-haspopup="dialog"');
    expect(trigger).not.toContain('aria-haspopup="menu"');
    expect(popover).toContain('role="region"');
    expect(popover).toContain('aria-labelledby="toolbar-settings-title"');
    expect(popover).toContain("Settings");
    expect(popover).toContain('role="radiogroup"');
    expect(popover).toContain('role="radio"');
    expect(popover).toContain("toolbar-popover__radio");
    expect(popover).not.toContain('role="menu"');
    expect(popover).not.toContain('role="menuitem"');
  });

  it("opens from ArrowDown on the trigger and focuses a control inside the popover", () => {
    expect(toolbar).toMatch(/event\.key === "ArrowDown" && !menuOpen\(\)/);
    expect(toolbar).toContain("openMenu()");
    expect(toolbar).toContain("focusFirstPopoverControl");
  });

  it("closes on focus departure without restoring the trigger", () => {
    expect(toolbar).toContain("function onMenuFocusOut");
    expect(toolbar).toMatch(/onFocusOut=\{onMenuFocusOut\}/);
    expect(toolbar).toMatch(/function onMenuFocusOut[\s\S]*closeMenu\(false\)/);
  });

  it("routes More appearance settings through Appearance entry context", () => {
    expect(shell).toContain("onOpenAppearance");
    expect(shell).toContain('setSettingsEntrySection("appearance")');
    expect(shell).toContain('activateShellCommand("ui.settings_open")');
    expect(shell).toContain("initialSection={settingsEntrySection()}");
    expect(popover).toContain("MORE_APPEARANCE_TEST_ID");
  });

  it("keeps theme-cycle out of the popover while still importing the live action projector", () => {
    expect(toolbar).not.toContain("ui.theme_cycle");
    expect(popover).not.toContain("ui.theme_cycle");
    expect(shell).toMatch(/\btoolbarMenuItems\b/);
  });
});
