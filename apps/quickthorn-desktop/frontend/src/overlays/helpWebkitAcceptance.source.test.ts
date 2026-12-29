import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { toolbarMenuItemTestId } from "../toolbar/toolbarMenu";

const specUrl = new URL("../../e2e/live-keymap-help.spec.ts", import.meta.url);
const helperUrl = new URL("../../e2e/helpers/help.ts", import.meta.url);
const handoffSpecUrl = new URL("../../e2e/keyboard-help-redesign.spec.ts", import.meta.url);
const visualSpecUrl = new URL("../../e2e/visual-keyboard-help-redesign.spec.ts", import.meta.url);

function source(url: URL): string {
  return existsSync(fileURLToPath(url)) ? readFileSync(url, "utf8") : "";
}

describe("packaged WebKit live-keymap Help acceptance", () => {
  it("proves the complete live registry and searchable displayed fields", () => {
    const spec = source(specUrl);
    const helper = source(helperUrl);

    expect(spec).toContain('QUICKTHORN_DESKTOP_BIN must select the exact release binary');
    expect(spec).toContain('page.keyboard.press("F1")');
    expect(spec).toContain('getByTestId("help-search")');
    expect(helper).toContain("readPaletteRegistry");
    expect(helper).toContain("readHelpRegistry");
    expect(helper).toContain(".shell-overlay__row-category");
    expect(helper).toContain("data-command-category");
    expect(helper).toContain("category: row.category");
    expect(spec).toContain("expectRegistryParity");
    expect(spec).toContain('replaceSearch(page, "Ctrl+PgUp")');
    expect(spec).toContain('replaceSearch(page, "Selection")');
    // The redesigned row says "No shortcut" in ordinary text; the old
    // `Unbound` keycap is gone (workspace-keyboard-help-redesign).
    expect(spec).toContain('getByTestId("help-no-shortcut")');
    expect(spec).toContain('getByTestId("help-unassigned")');
    expect(spec).toContain('getByTestId("help-category-panes")');
    expect(spec).not.toContain("help-overlay__binding-cap--unbound");
  });

  it("proves the Help → exact Keymap command → rebind → Back product loop", () => {
    const spec = source(handoffSpecUrl);

    expect(spec).toContain("QUICKTHORN_DESKTOP_BIN must select the exact release binary");
    expect(spec).toContain('getByTestId("help-details-panel-swap")');
    expect(spec).toContain('getByTestId("help-customize-panel.swap")');
    expect(spec).toContain('getByTestId("settings-section-keymap")');
    expect(spec).toContain('getByTestId("keymap-command-panel.swap")');
    expect(spec).toContain('getByTestId("keymap-rebind")');
    expect(spec).toContain('getByTestId("settings-back-to-help")');
    // The changed binding is read back through the shared query path, not
    // trusted from the label that reported it.
    expect(spec).toContain("quickthorn-cli");
    expect(spec).toContain("keymap");
    expect(spec).toContain('getByTestId("help-search")');
    expect(spec).toContain("Reset the fixture binding");
  });

  it("proves capture never runs the destructive command whose chord it takes", () => {
    const spec = source(handoffSpecUrl);

    expect(spec).toContain('getByTestId("help-customize-file.trash")');
    expect(spec).toContain('getByTestId("keymap-armed")');
    expect(spec).toContain('page.keyboard.press("F5")');
    expect(spec).toContain('toContainText("file.copy")');
    expect(spec).toContain("readdir(fixture.root)");
    expect(spec).toContain('getByTestId("keymap-reset-F5")');
  });

  it("checks the reference's own accessible semantics and focus restore", () => {
    const spec = source(handoffSpecUrl);

    expect(spec).toContain("aria-labelledby");
    expect(spec).toContain('semantics.countRole).toBe("status")');
    expect(spec).toContain('semantics.currentFlag).toBe("true")');
    expect(spec).toContain('semantics.closeLabel).toBe("Close Keyboard Help")');
    expect(spec).toContain('tag: "BUTTON"');
    expect(spec).toContain('getByTestId("pane-left-rows")).toBeFocused()');
  });

  it("captures the K01–K12 states without blessing a golden", () => {
    const spec = source(visualSpecUrl);

    expect(spec).toContain("workspace-keyboard-help-redesign");
    expect(spec).toContain("not regression goldens");
    expect(spec).toContain("k01-daylight.png");
    expect(spec).toContain("k10-night.png");
    expect(spec).toContain("k11-narrow.png");
    expect(spec).toContain("k12-keymap.png");
    expect(spec).toContain("contrastRatio");
    expect(spec).toContain("text-200.png");
  });

  it("proves live Config UI rebind, shared routing, and chord suppression", () => {
    const spec = source(specUrl);

    expect(spec).toContain('getByTestId("keymap-rebind")');
    expect(spec).toContain('page.keyboard.press("F5")');
    // The Settings/Help/Themes menu relocated from the fn-bar's right end to
    // the toolbar's Settings control (workspace-shell-redesign). Derived from
    // `toolbarMenuItemTestId` rather than retyped, so the hook and the spec
    // that drives Help through the real menu cannot drift apart.
    expect(spec).toContain(`getByTestId("${toolbarMenuItemTestId("ui.help_open")}")`);
    expect(spec).toContain('page.keyboard.type("Keyboard Help")');
    expect(spec).toContain("activeSideBeforeSuppressedChord");
    expect(spec).toContain('page.keyboard.press("Tab")');
    expect(spec).toContain('getByTestId("help-close").focus()');
    expect(spec).toContain('activeElementBeforeSuppressedChord).toBe("help-close")');
    expect(spec).toContain("activeElementBeforeSuppressedChord");
  });

  it("pins exact release execution and both pane focus restore paths", () => {
    const spec = source(specUrl);

    expect(spec).toContain("resolve(desktop.binary)");
    expect(spec).toContain("resolve(selectedBinary)");
    expect(spec).toContain('getByTestId("pane-left-rows")');
    expect(spec).toContain('getByTestId("pane-right-rows")');
    expect(spec).toContain('page.keyboard.press("Escape")');
    expect(spec).toContain('getByTestId("help-close")');
  });
});
