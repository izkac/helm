import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

/** The scroller element's opening tag — where background handlers must live. */
function scrollerTag(): string {
  const start = panel.indexOf('class="panel__scroller"');
  expect(start).toBeGreaterThan(-1);
  return panel.slice(start, panel.indexOf(">", panel.indexOf("tabindex=", start)));
}

describe("pane background pointer production route", () => {
  it("wires background press, click and native contextmenu on the focusable scroller", () => {
    const tag = scrollerTag();
    expect(tag).toContain("onMouseDown=");
    expect(tag).toContain("onClick=");
    expect(tag).toContain("onContextMenu=");
    expect(tag).toContain('tabindex="0"');
    expect(panel).toContain("createPaneBackgroundPointer()");
    expect(panel).toContain("props.onBackgroundClick");
    expect(panel).toContain("props.onBackgroundContextMenu");
  });

  it("suppresses the browser menu on background and keeps the empty pane focusable", () => {
    const handler = panel.slice(panel.indexOf("function handleBackgroundContextMenu"));
    expect(handler.slice(0, handler.indexOf("\n  }\n"))).toContain("event.preventDefault()");
    const click = panel.slice(panel.indexOf("function handleBackgroundClick"));
    expect(click.slice(0, click.indexOf("\n  }\n"))).toContain("scroller?.focus()");
  });

  it("routes the shell through the gateway plan and the typed folder scope", () => {
    expect(shell).toContain("pointerBackgroundPlan(");
    expect(shell).toContain('suspendRename("left-the-row")');
    expect(shell).toContain("folderContextPrepareArgs(");
    expect(shell).toContain("projectFolderContextMenu(");
    expect(shell).toContain("activateFolderContextMenuCommand(");
    expect(shell).toContain("propertiesRouter.routeFolder(");
    expect(shell).toContain("onBackgroundClick=");
    expect(shell).toContain("onBackgroundContextMenu=");
  });
});
