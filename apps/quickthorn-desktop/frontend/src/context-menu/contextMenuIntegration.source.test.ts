import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readSource = (relative: string) =>
  readFileSync(new URL(relative, import.meta.url), "utf8");

const component = readSource("./ContextMenu.tsx");
const panel = readSource("../panel/FilePanel.tsx");
const shell = readSource("../main.tsx");
const styles = readSource("../styles/base.css");

describe("context menu integration source contract", () => {
  it("keeps popup ownership outside the clipped virtual scroller", () => {
    expect(component).toContain("<Portal>");
    expect(component).toContain('position: "fixed"');
    expect(panel).toContain("onContextMenu");
    expect(panel).toContain("openKeyboardContextMenu");
    expect(panel).toContain('event.key !== "F10"');
    expect(shell).toContain("contextMenuIntent");
    expect(shell).toContain("openContextMenuAfterCursorPlacement");
    expect(shell).toContain("projectContextMenu(fnBarCommands() ?? [])");
  });

  it("has menu semantics, stable hooks, and no command-boundary bypass", () => {
    expect(component).toContain('role="menu"');
    expect(component).toContain('role="menuitem"');
    expect(component).toContain('role="separator"');
    expect(component).toContain("CONTEXT_MENU_TEST_ID");
    expect(component).toContain("entry.testId");
    expect(component).not.toMatch(/from "\.\.\/(?:api|coreCommandGateway|coreCommandBridge)"/);
    expect(shell).toContain("void activateOpenContextMenu(id)");
  });

  it("releases the row scope when a pane or tab change closes the menu", () => {
    const effect = shell.slice(
      shell.indexOf("if (intent != null && !contextMenuIdentityIsCurrent(intent))"),
    );
    expect(effect.slice(0, effect.indexOf("}"))).toContain("dismissOpenContextMenu()");
  });

  it("styles the portal with existing tokens and no row motion", () => {
    const menuStyles = styles.slice(styles.indexOf(".context-menu {"));
    expect(menuStyles).toContain("background: var(--surface-raised)");
    expect(menuStyles).toContain("border: 1px solid var(--border-strong)");
    expect(menuStyles).toContain("border-radius: var(--radius-md)");
    expect(menuStyles).toContain("color: var(--text-primary)");
    expect(menuStyles).toContain("box-shadow:");
    expect(menuStyles).toContain("z-index:");
    expect(menuStyles).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|oklch\(/i);
    expect(menuStyles).not.toMatch(/\.row[^\{]*\{[^}]*(?:animation|transition)\s*:/s);
  });

  it("bounds oversized menus to the viewport inset and scrolls their contents", () => {
    const menuRule = styles.match(/\.context-menu \{([^}]*)\}/)?.[1] ?? "";
    expect(menuRule).toContain("box-sizing: border-box");
    expect(menuRule).toContain("width: max-content");
    expect(menuRule).toContain("max-width: calc(100vw - 2 * var(--space-2))");
    expect(menuRule).toContain("max-height: calc(100vh - 2 * var(--space-2))");
    expect(menuRule).toContain("overflow: auto");
  });
});
